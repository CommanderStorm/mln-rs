//! End-to-end C Plugin ABI tests for Phase 3 declarative placement participation:
//! - `LayerDesc::participates_in_placement`
//! - `TileGeometryBuilder::add_collision_item`
//! - `Evaluation::placement` (`PlacementParams`, `OverlapMode`)
//! - `Tile::{placement_version, placement_states}` & `FrameInfo::placement_fade`
//! - `query_rendered_features` via shared `CollisionIndex`
//! - Style-order interleaving with built-in `symbol` layers

#![expect(clippy::disallowed_types, reason = "test probe in mln-rs-plugin-c without parking_lot dev-dependency")]

mod common;

use std::sync::{Arc, Mutex};

use common::CMapHost;
use mln_plugin::{
    CollisionItem, Draws, EvaluateCx, EvaluatedLayer, Evaluation, LayerDesc, LayerInput, LayerInstance, LayerPlugin,
    OverlapMode, PlacementItemState, PlacementParams, PrepareCx, RenderPasses, Result, TerrainMode, TileBuildCx,
    TileGeometryBuilder, TileOrder,
};
use mln_plugin_c::RegistryBuilder;

#[derive(Default)]
struct Probe {
    placement_fade: Option<f32>,
    placement_version: u64,
    placement_states: Vec<PlacementItemState>,
}

struct PlacingPlugin {
    probe: Arc<Mutex<Probe>>,
}

struct PlacingInstance {
    probe: Arc<Mutex<Probe>>,
}

impl LayerPlugin for PlacingPlugin {
    type Instance = PlacingInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: "org.maplibre.test-phase3-placing",
            input: LayerInput::GeometryTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: true,
            properties: &[],
        }
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        Ok(PlacingInstance { probe: Arc::clone(&self.probe) })
    }

    fn build_tile_geometry(&self, cx: &mut TileBuildCx<'_>, out: &mut TileGeometryBuilder<'_>) -> Result<()> {
        for i in 0..cx.feature_count() {
            let info = cx.load_feature(i)?;
            let ring = cx.feature_ring(0).expect("point feature has ring 0");
            let pt = ring[0];
            // Feature 0 gets sort_key 20.0, feature 1 gets sort_key 5.0 (places first),
            // feature 2 gets sort_key 10.0 (distant, places independently).
            let sort_key = match i {
                0 => 20.0,
                1 => 5.0,
                _ => 10.0,
            };
            out.add_collision_item(CollisionItem {
                anchor: [f32::from(pt.x), f32::from(pt.y)],
                elevation: 0.0,
                base_box_px: [-16.0, -16.0, 16.0, 16.0],
                sort_key,
                cross_tile_key: 0,
                feature_index: info.feature_index as u32,
            })?;
            cx.index_current_feature()?;
        }
        Ok(())
    }
}

impl LayerInstance for PlacingInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation {
            placement: Some(PlacementParams { overlap: OverlapMode::Never, ..PlacementParams::DEFAULT }),
            ..Evaluation::passes(RenderPasses::TRANSLUCENT)
        }
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, _out: &mut Draws<'_>) {
        let mut p = self.probe.lock().unwrap();
        p.placement_fade = Some(cx.frame().info().placement_fade);
        for i in 0..cx.tile_count() {
            let Some(tile) = cx.tile(i) else { continue };
            let version = tile.placement_version();
            if version > 0 {
                p.placement_version = version;
                p.placement_states = tile.placement_states().into_owned();
            }
        }
    }
}

#[test]
fn phase3_c_plugin_placement_and_query() {
    let probe = Arc::new(Mutex::new(Probe::default()));
    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder.register_layer(PlacingPlugin { probe: Arc::clone(&probe) }).expect("register placing plugin");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 256, 256);
    let style_json = r#"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "sources": {
            "pts": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [
                        {
                            "type": "Feature",
                            "properties": { "name": "loser" },
                            "geometry": { "type": "Point", "coordinates": [0, 0] }
                        },
                        {
                            "type": "Feature",
                            "properties": { "name": "winner" },
                            "geometry": { "type": "Point", "coordinates": [0, 0] }
                        },
                        {
                            "type": "Feature",
                            "properties": { "name": "distant" },
                            "geometry": { "type": "Point", "coordinates": [80, 0] }
                        }
                    ]
                }
            }
        },
        "layers": [{
            "id": "pins",
            "type": "org.maplibre.test-phase3-placing",
            "source": "pts"
        }]
    }"#;
    host.set_style_json(style_json);
    host.render_still();

    {
        let p = probe.lock().unwrap();
        assert_eq!(p.placement_fade, Some(1.0), "static mode placement_fade must be 1.0");
        assert!(p.placement_version >= 1, "placement_version must advance after placement");
        assert_eq!(
            p.placement_states,
            vec![
                PlacementItemState { opacity: 0.0, placed: false },
                PlacementItemState { opacity: 1.0, placed: true },
                PlacementItemState { opacity: 1.0, placed: true },
            ],
            "item 1 (sort_key 5) must beat colliding item 0 (sort_key 20); distant item 2 must place"
        );
    }

    // Center pixel (128, 128) maps to (0, 0): query_rendered_features must return only the placed winner!
    let hits = host.query_point(128.0, 128.0, None);
    assert_eq!(hits.len(), 1, "expected only the placed item at viewport center; got {hits:?}");
    assert_eq!(hits[0].layer_id, "pins");
    assert!(hits[0].feature_json.contains("winner"), "expected winner feature; got {}", hits[0].feature_json);
}

#[test]
fn phase3_c_plugin_interleaves_with_builtin_symbol_layer() {
    let probe = Arc::new(Mutex::new(Probe::default()));
    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder.register_layer(PlacingPlugin { probe: Arc::clone(&probe) }).expect("register placing plugin");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 256, 256);
    // 1) Built-in symbol layer ABOVE the placing plugin layer -> symbol wins at (0, 0), plugin does not place.
    let style_symbol_above = r#"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "sources": {
            "pts": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [{
                        "type": "Feature",
                        "properties": { "name": "center" },
                        "geometry": { "type": "Point", "coordinates": [0, 0] }
                    }]
                }
            }
        },
        "layers": [
            {
                "id": "plugin-pins",
                "type": "org.maplibre.test-phase3-placing",
                "source": "pts"
            },
            {
                "id": "builtin-icons",
                "type": "symbol",
                "source": "pts",
                "layout": {
                    "icon-image": "dot"
                }
            }
        ]
    }"#;
    host.set_style_json(style_symbol_above);
    let icon_pixels = vec![255u8; 32 * 32 * 4];
    host.set_style_image("dot", 32, 32, &icon_pixels, 1.0, false);
    host.render_still();

    {
        let p = probe.lock().unwrap();
        assert_eq!(
            p.placement_states,
            vec![PlacementItemState { opacity: 0.0, placed: false }],
            "built-in symbol layer above plugin layer must block the plugin item in style order"
        );
    }
    let hits = host.query_point(128.0, 128.0, None);
    assert_eq!(hits.len(), 1, "expected only built-in symbol hit; got {hits:?}");
    assert_eq!(hits[0].layer_id, "builtin-icons");

    // 2) Flip order: placing plugin layer ABOVE built-in symbol layer -> plugin wins at (0, 0) and blocks symbol.
    let style_plugin_above = r#"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "sources": {
            "pts": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [{
                        "type": "Feature",
                        "properties": { "name": "center" },
                        "geometry": { "type": "Point", "coordinates": [0, 0] }
                    }]
                }
            }
        },
        "layers": [
            {
                "id": "builtin-icons",
                "type": "symbol",
                "source": "pts",
                "layout": {
                    "icon-image": "dot"
                }
            },
            {
                "id": "plugin-pins",
                "type": "org.maplibre.test-phase3-placing",
                "source": "pts"
            }
        ]
    }"#;
    host.set_style_json(style_plugin_above);
    host.set_style_image("dot", 32, 32, &icon_pixels, 1.0, false);
    host.render_still();

    {
        let p = probe.lock().unwrap();
        assert_eq!(
            p.placement_states,
            vec![PlacementItemState { opacity: 1.0, placed: true }],
            "plugin layer above built-in symbol layer must place first and win in style order"
        );
    }
    let hits = host.query_point(128.0, 128.0, None);
    assert_eq!(hits.len(), 1, "expected only plugin hit when plugin blocks symbol; got {hits:?}");
    assert_eq!(hits[0].layer_id, "plugin-pins");
}
