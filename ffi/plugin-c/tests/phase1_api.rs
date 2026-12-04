//! End-to-end C Plugin ABI tests for Phase 1.2–1.5 additions:
//! - Extended data-driven paint binders (`Vec2`, `RotationDegrees`, `Enum`, `Bool`)
//!   and `PropertyDesc::with_transitions(false)` / `PropertyDesc::layout_data_driven`
//! - `LayerDesc::reports_content_elevation`, `Frame::light()`,
//!   `TileTransform::{volume_depth, depth_setback}`
//! - `ViewInfo::{center, roll_rad, fov_rad}`, `View::eye_world()`,
//!   `Frame::camera_relative_projection()`
//! - `Texture::{id, Clone, PartialEq}`, `Target::{set_size, holds}`,
//!   `Resources::write_texture_region()`
//! - `HitCx::{eval_paint_rotation_degrees, eval_layout_*}`

#![expect(clippy::disallowed_types, reason = "test probe in mln-rs-plugin-c without parking_lot dev-dependency")]

mod common;

use std::sync::{Arc, Mutex};

use common::CMapHost;
use mln_plugin::{
    Alignment, Color, DrawRange, Draws, EvaluateCx, EvaluatedLayer, Evaluation, Hit, HitCx, LayerDesc, LayerInput,
    LayerInstance, LayerPlugin, LightAnchor, LightInfo, PrepareCx, PropertyDefault, PropertyDesc, RenderPasses, Result,
    SamplerState, Target, TerrainMode, Texture, TextureChannelType, TextureFormat, TileBuildCx, TileGeometryBuilder,
    TileOrder, TileTransform, Vec2,
};
use mln_plugin_c::RegistryBuilder;

const PROPS: &[PropertyDesc<'static>] = &[
    // Paint slots: 0..4
    PropertyDesc::paint_data_driven("p-vec2", "a_vec2", PropertyDefault::Vec2(Vec2::new(1.0, 2.0)))
        .with_transitions(false),
    PropertyDesc::paint_data_driven("p-rot", "a_rot", PropertyDefault::RotationDegrees(15.0)),
    PropertyDesc::paint_data_driven(
        "p-enum",
        "a_enum",
        PropertyDefault::Enum { variants: &["low", "mid", "high"], default_index: 0 },
    ),
    PropertyDesc::paint_data_driven("p-bool", "a_bool", PropertyDefault::Bool(false)),
    // Layout slots: 0..7
    PropertyDesc::layout_data_driven("l-f32", PropertyDefault::Float(1.0)),
    PropertyDesc::layout_data_driven("l-bool", PropertyDefault::Bool(false)),
    PropertyDesc::layout_data_driven("l-color", PropertyDefault::Color(Color::WHITE)),
    PropertyDesc::layout_data_driven("l-vec2", PropertyDefault::Vec2(Vec2::new(0.0, 0.0))),
    PropertyDesc::layout_data_driven("l-rot", PropertyDefault::RotationDegrees(0.0)),
    PropertyDesc::layout_data_driven(
        "l-enum",
        PropertyDefault::Enum { variants: &["north", "south"], default_index: 0 },
    ),
    PropertyDesc::layout_data_driven("l-str", PropertyDefault::String("default")),
];

#[derive(Default)]
struct Probe {
    light: Option<LightInfo>,
    center: Option<(f64, f64)>,
    roll_rad: Option<f64>,
    fov_rad: Option<f64>,
    eye_world: Option<[f64; 3]>,
    cam_rel_center_clip: Option<[f32; 4]>,
    proj_with_setback_differs: bool,
    texture_id_matches_clone: bool,
    target_holds_before_draw: Option<bool>,
    target_resize_ok: bool,
    write_region_ok: bool,
    hit_paint_rot: Option<f32>,
    hit_layout_f32: Option<f32>,
    hit_layout_bool: Option<bool>,
    hit_layout_color: Option<Color>,
    hit_layout_vec2: Option<Vec2>,
    hit_layout_rot: Option<f32>,
    hit_layout_enum: Option<u32>,
    hit_layout_str: Option<String>,
}

struct Phase1Plugin {
    probe: Arc<Mutex<Probe>>,
}

struct Phase1Instance {
    probe: Arc<Mutex<Probe>>,
    tex: Option<Texture>,
    target: Option<Target>,
}

impl LayerPlugin for Phase1Plugin {
    type Instance = Phase1Instance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: "org.maplibre.test-phase1",
            input: LayerInput::GeometryTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            reports_content_elevation: true,
            reads_style_images: false,
            participates_in_placement: false,
            properties: PROPS,
        }
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        Ok(Phase1Instance { probe: Arc::clone(&self.probe), tex: None, target: None })
    }

    fn build_tile_geometry(&self, cx: &mut TileBuildCx<'_>, out: &mut TileGeometryBuilder<'_>) -> Result<()> {
        let mut vertices = Vec::<u8>::new();
        for i in 0..cx.feature_count() {
            let _ = cx.load_feature(i)?;
            cx.populate_binders(3)?;
            cx.index_current_feature()?;
            vertices.extend_from_slice(&[0u8; 12]);
        }
        if !vertices.is_empty() {
            out.add_vertices(&vertices, vertices.len() / 4, 4)?;
            out.add_indexes(&[0, 1, 2])?;
            out.add_draw_range(DrawRange::indexes(3))?;
            out.set_max_elevation(42.0)?;
        }
        Ok(())
    }

    fn query_radius(&self, _geometry: mln_plugin::TileGeometry<'_>, _evaluated: EvaluatedLayer<'_>) -> f32 {
        32.0
    }
}

impl LayerInstance for Phase1Instance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation::passes(RenderPasses::TRANSLUCENT)
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, _draws: &mut Draws<'_>) {
        let frame = cx.frame();
        let light = frame.light();
        let view = frame.view();
        let vinfo = view.info();
        let eye = view.eye_world();
        let (cx_w, cy_w) = view.world_from_lat_lng(vinfo.center).expect("world_from_lat_lng");
        let mat = frame.camera_relative_projection([cx_w, cy_w, 0.0], true);
        // Column 3 of `mat` is `mat * [0, 0, 0, 1]^T`, the clip position of `origin_world`.
        let center_clip = [mat[12], mat[13], mat[14], mat[15]];

        let mut proj_with_setback_differs = false;
        if let Some(tile) = cx.tiles().next() {
            let ubo_a =
                frame.tile_projection(tile.draw_id(), TileTransform::default()).expect("tile_projection default");
            let ubo_b = frame
                .tile_projection(
                    tile.draw_id(),
                    TileTransform {
                        translate: [0.0, 0.0],
                        translate_anchor: Alignment::Map,
                        near_clipped: false,
                        pixel_aligned: false,
                        volume_depth: true,
                        depth_setback: 0.01,
                    },
                )
                .expect("tile_projection setback");
            proj_with_setback_differs = ubo_a.matrix != ubo_b.matrix;
        }

        let mut res = cx.resources();
        let tex = self.tex.get_or_insert_with(|| {
            let t = res.create_texture(TextureFormat::Rgba8Unorm, SamplerState::default()).expect("create_texture");
            res.write_texture(&t, &[0u8; 4 * 4 * 4], 4, 4).expect("write_texture");
            t
        });
        let cloned = tex.clone();
        let texture_id_matches_clone = tex.id() != 0 && tex.id() == cloned.id() && *tex == cloned;
        let write_region_ok = res.write_texture_region(tex, &[255u8; 2 * 2 * 4], 1, 1, 2, 2).is_ok();

        let target = self.target.get_or_insert_with(|| {
            res.create_target(8, 8, TextureChannelType::UnsignedByte, Color::TRANSPARENT).expect("create_target")
        });
        let target_holds_before_draw = Some(target.holds(&res));
        let target_resize_ok = target.set_size(&mut res, 16, 16).is_ok();

        let mut probe = self.probe.lock().unwrap();
        probe.light = Some(light);
        probe.center = Some((vinfo.center.latitude, vinfo.center.longitude));
        probe.roll_rad = Some(vinfo.roll_rad);
        probe.fov_rad = Some(vinfo.fov_rad);
        probe.eye_world = Some(eye);
        probe.cam_rel_center_clip = Some(center_clip);
        probe.proj_with_setback_differs = proj_with_setback_differs;
        probe.texture_id_matches_clone = texture_id_matches_clone;
        probe.target_holds_before_draw = target_holds_before_draw;
        probe.target_resize_ok = target_resize_ok;
        probe.write_region_ok = write_region_ok;
    }

    fn hit(&self, cx: HitCx<'_>) -> Hit {
        let mut probe = self.probe.lock().unwrap();
        probe.hit_paint_rot = cx.eval_paint_rotation_degrees(1).ok();
        probe.hit_layout_f32 = cx.eval_layout_f32(0).ok();
        probe.hit_layout_bool = cx.eval_layout_bool(1).ok();
        probe.hit_layout_color = cx.eval_layout_color(2).ok();
        probe.hit_layout_vec2 = cx.eval_layout_vec2(3).ok();
        probe.hit_layout_rot = cx.eval_layout_rotation_degrees(4).ok();
        probe.hit_layout_enum = cx.eval_layout_enum(5).ok();
        probe.hit_layout_str = cx.eval_layout_string(6).ok();
        Hit::InPlace
    }
}

#[test]
fn phase1_c_plugin_abi_surface() {
    let probe = Arc::new(Mutex::new(Probe::default()));

    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder.register_layer(Phase1Plugin { probe: Arc::clone(&probe) }).expect("register phase1 plugin");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 64, 64);
    let style_json = r##"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "state": {
            "hitSize": { "default": 9.5 }
        },
        "light": {
            "anchor": "map",
            "color": "#ff8000",
            "intensity": 0.75,
            "position": [1.5, 90, 45]
        },
        "sources": {
            "pts": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [{
                        "type": "Feature",
                        "id": 1,
                        "properties": {
                            "rot": 123,
                            "lf": 9.5,
                            "lb": true,
                            "lc": "#00ff00",
                            "lv": [7, 8],
                            "lr": 270,
                            "le": "south",
                            "ls": "hello"
                        },
                        "geometry": { "type": "Point", "coordinates": [0, 0] }
                    }]
                }
            }
        },
        "layers": [{
            "id": "p1",
            "type": "org.maplibre.test-phase1",
            "source": "pts",
            "layout": {
                "l-f32": ["global-state", "hitSize"],
                "l-bool": ["get", "lb"],
                "l-color": ["get", "lc"],
                "l-vec2": ["get", "lv"],
                "l-rot": ["get", "lr"],
                "l-enum": ["get", "le"],
                "l-str": ["get", "ls"]
            },
            "paint": {
                "p-vec2": ["get", "lv"],
                "p-rot": ["get", "rot"],
                "p-enum": "high",
                "p-bool": true
            }
        }]
    }"##;
    host.set_style_json(style_json);
    host.render_still();

    let hits = host.query_point(32.0, 32.0, None);
    assert_eq!(hits.len(), 1, "expected point feature hit at map center");

    let p = probe.lock().unwrap();
    let light = p.light.expect("light recorded");
    assert_eq!(light.anchor, LightAnchor::Map);
    assert!((light.intensity - 0.75).abs() < 1e-4);
    assert!((light.color.r - 1.0).abs() < 1e-3 && (light.color.g - 128.0 / 255.0).abs() < 1e-2);
    // Cartesian position for spherical [1.5, 90, 45] is non-zero.
    let pos_len = (light.position[0].powi(2) + light.position[1].powi(2) + light.position[2].powi(2)).sqrt();
    assert!((pos_len - 1.5).abs() < 1e-3, "expected light radius ~1.5, got {pos_len}");

    let (lat, lng) = p.center.expect("center recorded");
    assert!(lat.abs() < 1e-4 && lng.abs() < 1e-4);
    assert!(p.roll_rad.expect("roll_rad").abs() < 1e-6);
    assert!(p.fov_rad.expect("fov_rad") > 0.1);
    let eye = p.eye_world.expect("eye_world");
    assert!((eye[0] - 0.5).abs() < 1e-4 && (eye[1] - 0.5).abs() < 1e-4 && eye[2] > 0.0);
    let clip = p.cam_rel_center_clip.expect("cam_rel_center_clip");
    assert!(clip[3].abs() > 1e-4);
    assert!((clip[0] / clip[3]).abs() < 1e-3 && (clip[1] / clip[3]).abs() < 1e-3);

    assert!(p.proj_with_setback_differs, "depth_setback should modify tile projection matrix");
    assert!(p.texture_id_matches_clone, "Texture::clone should preserve id and equality");
    assert_eq!(p.target_holds_before_draw, Some(false));
    assert!(p.target_resize_ok);
    assert!(p.write_region_ok);

    assert_eq!(p.hit_paint_rot, Some(123.0));
    assert_eq!(p.hit_layout_f32, Some(9.5));
    assert_eq!(p.hit_layout_bool, Some(true));
    let lc = p.hit_layout_color.expect("hit_layout_color");
    assert!(lc.r < 1e-3 && (lc.g - 1.0).abs() < 1e-3 && lc.b < 1e-3);
    assert_eq!(p.hit_layout_vec2, Some(Vec2::new(7.0, 8.0)));
    assert_eq!(p.hit_layout_rot, Some(270.0));
    assert_eq!(p.hit_layout_enum, Some(1));
    assert_eq!(p.hit_layout_str.as_deref(), Some("hello"));
}
