//! End-to-end C Plugin ABI tests for Phase 2 additions:
//! - `TILE_EXTENT` constant (`8192`)
//! - `LoadedFeatureInfo::id` (`U64`, `I64`, `String` via `promoteId`, `None`)
//! - `LayerDesc::reads_style_images` + `TileBuildCx::depend_on_image`
//! - `PrepareCx::{style_image_version, style_image_info, style_image_pixels}`
//! - `PrepareCx::{request_repaint, request_repaint_after_ns}`
//! - `mln_plugin_c::clock_now_ns()`

#![expect(clippy::disallowed_types, reason = "test probe in mln-rs-plugin-c without parking_lot dev-dependency")]

mod common;

use std::sync::{Arc, Mutex};

use common::{CMapHost, RegistryBuilder};
use mln_plugin::{
    DrawRange, Draws, EvaluateCx, EvaluatedLayer, Evaluation, FeatureId, LayerDesc, LayerInput, LayerInstance,
    LayerPlugin, PrepareCx, RenderPasses, Result, StyleImageInfo, TILE_EXTENT, TerrainMode, TileBuildCx,
    TileGeometryBuilder, TileOrder,
};

#[derive(Default)]
struct Probe {
    feature_ids: Vec<Option<FeatureId>>,
    build_count: usize,
    seen_versions: Vec<u64>,
    seen_info: Option<StyleImageInfo>,
    seen_pixels: Option<Vec<u8>>,
    missing_info: Option<StyleImageInfo>,
    missing_pixels_present: bool,
}

struct Phase2Plugin {
    probe: Arc<Mutex<Probe>>,
}

struct Phase2Instance {
    probe: Arc<Mutex<Probe>>,
}

impl LayerPlugin for Phase2Plugin {
    type Instance = Phase2Instance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: "org.maplibre.test-phase2",
            input: LayerInput::GeometryTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            reports_content_elevation: false,
            reads_style_images: true,
            participates_in_placement: false,
            properties: &[],
        }
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        Ok(Phase2Instance { probe: Arc::clone(&self.probe) })
    }

    fn build_tile_geometry(&self, cx: &mut TileBuildCx<'_>, out: &mut TileGeometryBuilder<'_>) -> Result<()> {
        let mut ids = Vec::new();
        let mut vertices = Vec::<u8>::new();
        for i in 0..cx.feature_count() {
            let info = cx.load_feature(i)?;
            ids.push(info.id);
            vertices.extend_from_slice(&[0u8; 8]);
            cx.populate_binders(i + 1)?;
            cx.index_current_feature()?;
        }
        cx.depend_on_image("anim-icon")?;
        if !vertices.is_empty() {
            out.add_vertices(&vertices, vertices.len() / 8, 8)?;
            let idx: Vec<u16> = (0..(vertices.len() / 8) as u16).collect();
            out.add_indexes(&idx)?;
            out.add_draw_range(DrawRange::indexes(idx.len() as u32))?;
        }
        let mut p = self.probe.lock().unwrap();
        p.build_count += 1;
        p.feature_ids = ids;
        Ok(())
    }
}

impl LayerInstance for Phase2Instance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation::passes(RenderPasses::TRANSLUCENT)
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, _out: &mut Draws<'_>) {
        // Exercise both prepare-time repaint hooks over C ABI (safe no-ops in static mode).
        cx.request_repaint();
        cx.request_repaint_after_ns(50_000_000);

        let version = cx.style_image_version();
        let info = cx.style_image_info("anim-icon");
        let pixels = cx.style_image_pixels("anim-icon").map(<[u8]>::to_vec);
        let missing_info = cx.style_image_info("does-not-exist");
        let missing_pixels_present = cx.style_image_pixels("does-not-exist").is_some();

        let mut p = self.probe.lock().unwrap();
        p.seen_versions.push(version);
        if info.is_some() {
            p.seen_info = info;
        }
        if pixels.is_some() {
            p.seen_pixels = pixels;
        }
        p.missing_info = missing_info;
        p.missing_pixels_present = missing_pixels_present;
    }
}

#[test]
fn phase2_c_plugin_abi_surface() {
    assert_eq!(TILE_EXTENT, 8192);
    assert_eq!(mln_plugin_c::abi::TILE_EXTENT, TILE_EXTENT);

    let probe = Arc::new(Mutex::new(Probe::default()));
    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder
        .load_plugin(|reg| {
            let t0 = reg.clock_now_ns()?;
            let t1 = mln_plugin_c::clock_now_ns();
            assert!(t1 >= t0, "clock_now_ns() must be monotonic ({t0} -> {t1})");
            reg.register_layer(Phase2Plugin { probe: Arc::clone(&probe) })?;
            Ok(())
        })
        .expect("register phase2 plugin");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 64, 64);
    let style_json = r#"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "sources": {
            "pts": {
                "type": "geojson",
                "promoteId": "key",
                "data": {
                    "type": "FeatureCollection",
                    "features": [
                        {
                            "type": "Feature",
                            "properties": { "key": 42 },
                            "geometry": { "type": "Point", "coordinates": [0, 0] }
                        },
                        {
                            "type": "Feature",
                            "properties": { "key": -7 },
                            "geometry": { "type": "Point", "coordinates": [1, 0] }
                        },
                        {
                            "type": "Feature",
                            "properties": { "key": "alpha" },
                            "geometry": { "type": "Point", "coordinates": [0, 1] }
                        },
                        {
                            "type": "Feature",
                            "properties": {},
                            "geometry": { "type": "Point", "coordinates": [-1, 0] }
                        }
                    ]
                }
            }
        },
        "layers": [{
            "id": "p2",
            "type": "org.maplibre.test-phase2",
            "source": "pts"
        }]
    }"#;
    host.set_style_json(style_json);

    let pixels_v1: Vec<u8> = vec![
        10, 20, 30, 255, 40, 50, 60, 255, // row 0
        70, 80, 90, 255, 100, 110, 120, 255, // row 1
    ];
    host.set_style_image("anim-icon", 2, 2, &pixels_v1, 2.0, true);
    host.render_still();

    let (v1, builds_v1) = {
        let p = probe.lock().unwrap();
        assert_eq!(
            p.feature_ids,
            vec![Some(FeatureId::U64(42)), Some(FeatureId::I64(-7)), Some(FeatureId::String("alpha".to_owned())), None,],
            "promoteId must surface U64, I64, String, and None FeatureIds across the C ABI"
        );
        assert_eq!(p.seen_info, Some(StyleImageInfo { width: 2, height: 2, pixel_ratio: 2.0, sdf: true }));
        assert_eq!(p.seen_pixels.as_deref(), Some(pixels_v1.as_slice()));
        assert_eq!(p.missing_info, None);
        assert!(!p.missing_pixels_present);
        let v = *p.seen_versions.last().expect("at least one prepare call");
        assert!(v >= 1, "expected style_image_version >= 1 after adding image, got {v}");
        (v, p.build_count)
    };

    // Updating the image (with a new size) must bump style_image_version, expose
    // the new metadata + pixels, and trigger tile relayout because of depend_on_image.
    let pixels_v2: Vec<u8> = vec![200, 100, 50, 255];
    host.set_style_image("anim-icon", 1, 1, &pixels_v2, 1.0, false);
    host.render_still();

    let p = probe.lock().unwrap();
    let v2 = *p.seen_versions.last().expect("prepare after update");
    assert!(v2 > v1, "style_image_version must increment on image update ({v1} -> {v2})");
    assert!(p.build_count > builds_v1, "changing depended-on image dimensions must trigger relayout");
    assert_eq!(p.seen_info, Some(StyleImageInfo { width: 1, height: 1, pixel_ratio: 1.0, sdf: false }));
    assert_eq!(p.seen_pixels.as_deref(), Some(pixels_v2.as_slice()));
}
