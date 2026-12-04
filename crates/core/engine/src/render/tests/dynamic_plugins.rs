//! End-to-end integration tests for dynamic layer types, dynamic source types,
//! and `RegistryBuilder` dynamic registration hooks.

use std::any::Any;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use mln_gfx::projection_variant::ProjectionVariant;
use mln_style::error::Error;
use mln_style::feature::{FeatureState, GeometryCollection, GeometryTileFeature, Identifier, PropertyMap, Value};
use mln_style::layer::dynamic::{DynamicDefault, DynamicLayerDesc, DynamicPropertyDesc, DynamicStyleLayerType};
use mln_style::layer::{LayerTypeInfo, PropertyScope, SourceKind};
use mln_style::size::Size;
use mln_style::source::SourceTypeInfo;
use mln_style::source::dynamic::{DynamicSourceData, DynamicStyleSourceType};
use mln_style::time::Instant;
use mln_style::{Source, Style};
use parking_lot::Mutex;

use super::{TestRenderer, update_parameters};
use crate::RegistryBuilder;
use crate::camera::transform::Transform;
use crate::camera::{CameraOptions, ConstrainMode};
use crate::draw::draws::Draws;
use crate::draw::range::DrawRange;
use crate::layer::dynamic::{
    DynamicBucket, DynamicBuildCx, DynamicEvaluateCx, DynamicFrameTile, DynamicLayerConfig, DynamicLayerHandler,
    DynamicLayerInstance, DynamicLayerType, DynamicLayerValues, DynamicPrepareCx, DynamicTileCx, DynamicTileData,
};
use crate::layer::{Evaluation, Hit};
use crate::map::MapMode;
use crate::query::feature_index::QueryRegion;
use crate::render::events::RendererEvent;
use crate::render::update_parameters::UpdateParameters;
use crate::source::dynamic::{
    DynamicLoadContext, DynamicOrigin, DynamicOriginUpdate, DynamicSourceHandler, DynamicSourceType,
    DynamicSourceTypeError, DynamicTileItem, DynamicWorldCopy,
};
use crate::source::{Cover, SourceSummary};
use crate::tile::{GeoJsonFeature, TileData};

// -- Dynamic SourceKind::None layer (e.g., animated overlay / puck) --

#[derive(Default)]
struct OverlayProbe {
    evaluate_times: Vec<Option<Instant>>,
    prepare_variants: Vec<ProjectionVariant>,
    repaint_until: Option<Instant>,
}

struct OverlayHandler {
    probe: Arc<Mutex<OverlayProbe>>,
}

struct OverlayInstance {
    probe: Arc<Mutex<OverlayProbe>>,
}

impl DynamicLayerHandler for OverlayHandler {
    fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
        Box::new(OverlayInstance { probe: Arc::clone(&self.probe) })
    }
}

impl DynamicLayerInstance for OverlayInstance {
    fn evaluate(&mut self, cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
        let now = cx.time_point();
        let mut probe = self.probe.lock();
        probe.evaluate_times.push(now);
        let needs_repaint = match (now, probe.repaint_until) {
            (Some(now), Some(until)) => now < until,
            _ => false,
        };
        Evaluation { needs_repaint, ..Evaluation::TRANSLUCENT }
    }

    fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, _tiles: &[DynamicFrameTile<'_>], _out: &mut Draws) {
        self.probe.lock().prepare_variants.push(cx.projection_variant());
    }
}

// -- Dynamic Geometry Source + Dynamic Geometry Layer --

fn single_point_tile_data(radius: f64) -> TileData {
    let mut props = PropertyMap::new();
    props.insert("r".to_owned(), Value::Double(radius));
    let feature = GeoJsonFeature {
        geometry: Some(geo_types::Geometry::Point(geo_types::Point::new(4096i16, 4096i16))),
        properties: Arc::new(props),
        id: Identifier::Uint(1),
    };
    TileData::Features(Arc::new(vec![feature]))
}

struct ReplyPayload {
    radius: f64,
}

#[derive(Default)]
struct SourceProbe {
    options_seen: Vec<String>,
    replies_unwrapped: usize,
}

struct StubDynamicOrigin {
    radius: f64,
    probe: Arc<Mutex<SourceProbe>>,
}

impl DynamicOrigin for StubDynamicOrigin {
    fn kind(&self) -> SourceKind {
        SourceKind::Geometry
    }

    fn update(&mut self, update: &mut DynamicOriginUpdate<'_>) -> Option<Cover> {
        if let Some(data) = DynamicSourceData::recover(update.source()) {
            self.probe.lock().options_seen.push(data.options_json().to_owned());
        }
        Some(Cover {
            tile_size: 512,
            zoom_range: mln_style::range::Range::new(0, 1),
            bounds: None,
            round_zoom: false,
            overscale: true,
            prefetch: false,
            synchronous: false,
        })
    }

    fn start(&mut self, cx: &mut DynamicLoadContext<'_, '_>, _copy: Option<DynamicWorldCopy<'_>>) -> Box<dyn Any> {
        // Send a typed Box<dyn Any + Send> through Replier to verify DynamicOriginAdapter unwraps the double box.
        let replier = cx.begin_load();
        let payload: Box<dyn Any + Send> = Box::new(ReplyPayload { radius: self.radius });
        replier.send(payload);
        Box::new(())
    }

    fn receive(&mut self, _tile: &mut dyn Any, reply: Box<dyn Any + Send>, cx: &mut DynamicLoadContext<'_, '_>) {
        let payload = reply.downcast::<ReplyPayload>().expect("DynamicOriginAdapter must unwrap Replier's outer box");
        self.probe.lock().replies_unwrapped += 1;
        cx.deliver(Some(DynamicTileItem::Geometry(single_point_tile_data(payload.radius))));
    }
}

struct StubSourceHandler {
    probe: Arc<Mutex<SourceProbe>>,
}

impl DynamicSourceHandler for StubSourceHandler {
    fn supply(&self, source: &Source) -> Box<dyn DynamicOrigin> {
        let radius = DynamicSourceData::recover(source)
            .and_then(|d| serde_json::from_str::<serde_json::Value>(d.options_json()).ok())
            .and_then(|v| v.get("radius").and_then(serde_json::Value::as_f64))
            .unwrap_or(10.0);
        Box::new(StubDynamicOrigin { radius, probe: Arc::clone(&self.probe) })
    }

    fn summary(&self, _source: &Source) -> SourceSummary {
        SourceSummary::default()
    }
}

#[derive(Default)]
struct GeomLayerProbe {
    buckets_built: usize,
    tiles_created: usize,
    prepared_metadata_lens: Vec<usize>,
    hits_checked: usize,
}

struct GeomLayerHandler {
    probe: Arc<Mutex<GeomLayerProbe>>,
}

struct GeomLayerInstance {
    probe: Arc<Mutex<GeomLayerProbe>>,
}

impl DynamicLayerHandler for GeomLayerHandler {
    fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
        Box::new(GeomLayerInstance { probe: Arc::clone(&self.probe) })
    }

    fn build_bucket(&self, cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, Error> {
        let layer = cx.source_layer()?;
        let selected: Vec<usize> = cx.selected_features().to_vec();
        assert_eq!(selected.len(), 1);
        for &feature_index in &selected {
            let feature = layer.feature(feature_index).expect("selected feature exists");
            let geometry = feature.geometries().expect("valid geometry");
            cx.populate_binders(feature_index, &feature, 3);
            cx.index_feature(feature_index, &geometry);
        }
        let mut bucket = DynamicBucket {
            vertices: vec![],
            indexes: vec![],
            binders: cx.take_binders(),
            ranges: vec![DrawRange::indexes(0)],
            metadata: vec![1, 2, 3, 4],
            max_elevation: 0.0,
            ..DynamicBucket::default()
        };
        bucket.add_vertices(vec![0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1], 3, 4);
        bucket.add_indexes(vec![0, 1, 2]);
        self.probe.lock().buckets_built += 1;
        Ok(Some(bucket))
    }
}

impl DynamicLayerInstance for GeomLayerInstance {
    fn evaluate(&mut self, _cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
        Evaluation::TRANSLUCENT
    }

    fn tile(
        &mut self,
        cx: &mut DynamicTileCx<'_, '_>,
        tile: &DynamicFrameTile<'_>,
        _previous: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Any>> {
        let _ = cx.projection_variant();
        let DynamicTileData::Geometry { bucket, .. } = tile.data() else {
            panic!("expected geometry tile data");
        };
        self.probe.lock().tiles_created += 1;
        Some(Box::new(bucket.metadata.len()))
    }

    fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, tiles: &[DynamicFrameTile<'_>], _out: &mut Draws) {
        let mut probe = self.probe.lock();
        for tile in tiles {
            if let Some(len) = cx.tile_state(&tile.id()).and_then(|s| s.downcast_ref::<usize>()) {
                probe.prepared_metadata_lens.push(*len);
            }
        }
    }

    fn hit(
        &self,
        _values: &DynamicLayerValues,
        _region: &QueryRegion<'_>,
        _feature: &dyn GeometryTileFeature,
        _geometry: &GeometryCollection,
        _feature_state: &FeatureState,
    ) -> Hit {
        self.probe.lock().hits_checked += 1;
        Hit::InPlace
    }
}

fn render_frame(
    renderer: &mut TestRenderer,
    style: &Arc<Style>,
    transform: &Transform,
    mode: MapMode,
    time_point: Option<Instant>,
) -> (bool, Option<Instant>) {
    let params = UpdateParameters {
        time_point,
        fade_duration: Some(Duration::ZERO),
        ..update_parameters(Arc::clone(style), transform.view().clone(), mode)
    };
    renderer
        .frame(&Arc::new(params))
        .into_iter()
        .find_map(|event| match event {
            RendererEvent::RenderFrameFinished { needs_repaint, repaint_at, error, .. } => {
                assert!(error.is_none(), "frame failed: {error:?}");
                Some((needs_repaint, repaint_at))
            }
            _ => None,
        })
        .expect("the frame's report")
}

#[test]
fn registry_builder_tracks_and_deduplicates_dynamic_types_and_rejects_source_kind_none() {
    let bad_style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:none-src", layer_kind: SourceKind::None, from_json: true },
        None,
    )
    .unwrap();
    let dummy_probe = Arc::new(Mutex::new(SourceProbe::default()));
    assert_eq!(
        DynamicSourceType::leak(bad_style_src, Arc::new(StubSourceHandler { probe: Arc::clone(&dummy_probe) }))
            .unwrap_err(),
        DynamicSourceTypeError::InvalidSourceKind("test:none-src".to_owned())
    );

    let style_layer = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:reg-layer", source: SourceKind::None, from_json: true },
        properties: vec![],
    })
    .unwrap();
    let engine_layer = DynamicLayerType::leak(
        DynamicLayerConfig::new(style_layer),
        Arc::new(OverlayHandler { probe: Arc::new(Mutex::new(OverlayProbe::default())) }),
    );
    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:reg-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(style_src, Arc::new(StubSourceHandler { probe: dummy_probe })).unwrap();

    let mut builder = RegistryBuilder::new();
    assert!(!builder.has_layer_type("test:reg-layer"));
    assert!(!builder.has_source_type("test:reg-src"));

    builder.add_dynamic_layer_type(engine_layer).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    assert!(builder.has_layer_type("test:reg-layer"));
    assert!(builder.has_source_type("test:reg-src"));

    // Duplicate registrations are rejected.
    assert!(builder.add_dynamic_layer_type(engine_layer).is_err());
    assert!(builder.add_dynamic_source_type(engine_src).is_err());
}

#[test]
fn dynamic_overlay_layer_receives_time_point_and_signals_repaints_through_renderer() {
    let probe = Arc::new(Mutex::new(OverlayProbe::default()));
    let t0 = crate::tests::start_time();
    let until = t0 + Duration::from_millis(200);
    probe.lock().repaint_until = Some(until);

    let style_layer = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:dyn-overlay", source: SourceKind::None, from_json: true },
        properties: vec![DynamicPropertyDesc {
            name: "pulse",
            scope: PropertyScope::Paint,
            data_driven: false,
            default: DynamicDefault::Float(1.0),
            attribute: None,
            paint_lays_out: false,
            resource: None,
        }],
    })
    .unwrap();
    let engine_layer = DynamicLayerType::leak(
        DynamicLayerConfig::new(style_layer),
        Arc::new(OverlayHandler { probe: Arc::clone(&probe) }),
    );

    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_layer_type(engine_layer).unwrap();
    let registry = builder.build();

    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{"version":8,"transition":{"duration":0},"sources":{},"layers":[{"id":"ov","type":"test:dyn-overlay","paint":{"pulse":2}}]}"#,
        )
        .unwrap(),
    );
    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    let (repaint_0, _) = render_frame(&mut renderer, &style, &transform, MapMode::Continuous, Some(t0));
    assert!(repaint_0, "before deadline should request repaint");
    let (repaint_1, _) = render_frame(&mut renderer, &style, &transform, MapMode::Continuous, Some(until));
    assert!(!repaint_1, "at deadline should stop requesting repaint");

    let recorded = probe.lock();
    assert_eq!(recorded.evaluate_times, vec![Some(t0), Some(until)]);
    assert_eq!(recorded.prepare_variants, vec![ProjectionVariant::Mercator, ProjectionVariant::Mercator]);
}

#[test]
fn dynamic_geometry_source_and_layer_deliver_tiles_build_buckets_and_prepare() {
    static STYLE_LAYER: OnceLock<&'static DynamicStyleLayerType> = OnceLock::new();
    let src_probe = Arc::new(Mutex::new(SourceProbe::default()));
    let layer_probe = Arc::new(Mutex::new(GeomLayerProbe::default()));

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:dyn-geom-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src =
        DynamicSourceType::leak(style_src, Arc::new(StubSourceHandler { probe: Arc::clone(&src_probe) })).unwrap();

    let style_layer = *STYLE_LAYER.get_or_init(|| {
        DynamicStyleLayerType::leak(DynamicLayerDesc {
            info: LayerTypeInfo { name: "test:dyn-geom-layer", source: SourceKind::Geometry, from_json: true },
            properties: vec![DynamicPropertyDesc {
                name: "dot-radius",
                scope: PropertyScope::Paint,
                data_driven: true,
                default: DynamicDefault::Float(4.0),
                attribute: Some("a_radius"),
                paint_lays_out: false,
                resource: None,
            }],
        })
        .unwrap()
    });
    let engine_layer = DynamicLayerType::leak(
        DynamicLayerConfig::new(style_layer),
        Arc::new(GeomLayerHandler { probe: Arc::clone(&layer_probe) }),
    );

    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_dynamic_layer_type(engine_layer).unwrap();
    let registry = builder.build();

    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:dyn-geom-src", "radius": 14 } },
                "layers": [{
                    "id": "dots",
                    "type": "test:dyn-geom-layer",
                    "source": "s",
                    "source-layer": "pts",
                    "paint": { "dot-radius": ["get", "r"] }
                }]
            }"#,
        )
        .unwrap(),
    );

    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    // Drive frames + local worker pool until tile delivery, bucket build, and prepare run.
    for _ in 0..4 {
        render_frame(&mut renderer, &style, &transform, MapMode::Continuous, None);
        pool.run_all();
    }

    assert!(src_probe.lock().options_seen.iter().any(|s| s.contains("\"radius\":14")));
    assert!(src_probe.lock().replies_unwrapped >= 1, "Replier reply must unwrap and reach DynamicOrigin::receive");
    assert!(layer_probe.lock().buckets_built >= 1, "DynamicLayerHandler::build_bucket must run on delivered geometry");
    assert!(layer_probe.lock().tiles_created >= 1, "DynamicLayerInstance::tile must create per-tile state");
    assert!(
        layer_probe.lock().prepared_metadata_lens.contains(&4),
        "DynamicLayerInstance::prepare must read tile state back"
    );
}

// -- A plugin layer's draw resources --

#[derive(Default)]
struct ModelProbe {
    decoded: Vec<(u32, String)>,
    /// What each `create_tile_resources` saw of the tile's draw resource 0.
    tile_resources: Vec<Option<String>>,
    /// Weak handles recorded when tiles saw their resources, to verify drop timing.
    weak_handles: Vec<mln_plugin::WeakResource>,
}

struct ModelPlugin {
    probe: Arc<Mutex<ModelProbe>>,
}

struct ModelInstance {
    probe: Arc<Mutex<ModelProbe>>,
}

const MODEL_PROPERTIES: &[mln_plugin::PropertyDesc<'static>] =
    &[mln_plugin::PropertyDesc::resource("model", "", mln_plugin::ResourceUse::DRAW)];

impl mln_plugin::LayerPlugin for ModelPlugin {
    type Instance = ModelInstance;

    fn desc(&self) -> mln_plugin::LayerDesc<'_> {
        mln_plugin::LayerDesc {
            name: "test:model",
            input: mln_plugin::LayerInput::GeometryTiles,
            tile_order: mln_plugin::TileOrder::ById,
            terrain_mode: mln_plugin::TerrainMode::Flat,
            is_volume: false,
            properties: MODEL_PROPERTIES,
        }
    }

    fn create_instance(&self, _evaluated: mln_plugin::EvaluatedLayer<'_>) -> mln_plugin::Result<ModelInstance> {
        Ok(ModelInstance { probe: Arc::clone(&self.probe) })
    }

    fn decode_resource(
        &self,
        cx: &mln_plugin::ResourceDecodeCx<'_>,
        out: &mut mln_plugin::ResourceBuilder<'_>,
    ) -> mln_plugin::Result<()> {
        self.probe.lock().decoded.push((cx.kind(), cx.url().to_owned()));
        let text = std::str::from_utf8(cx.bytes()).map_err(|_| mln_plugin::Error::invalid_argument("not UTF-8"))?;
        out.add_buffer(text.as_bytes())?;
        Ok(())
    }

    fn build_tile_geometry(
        &self,
        cx: &mut mln_plugin::TileBuildCx<'_>,
        _out: &mut mln_plugin::TileGeometryBuilder<'_>,
    ) -> mln_plugin::Result<()> {
        for feature in 0..cx.feature_count() {
            cx.load_feature(feature)?;
            cx.eval_draw_resource(0, 0, true)?;
        }
        Ok(())
    }
}

impl mln_plugin::LayerInstance for ModelInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: mln_plugin::EvaluateCx<'_>) -> mln_plugin::Evaluation {
        mln_plugin::Evaluation::passes(mln_plugin::RenderPasses::TRANSLUCENT)
    }

    fn create_tile_resources(
        &mut self,
        cx: &mut mln_plugin::TileCx<'_>,
        _previous: Option<&mut ()>,
    ) -> mln_plugin::Result<Option<()>> {
        let model = cx.resource(0).map(|resource| {
            self.probe.lock().weak_handles.push(resource.downgrade());
            String::from_utf8(resource.buffer(0).unwrap_or(&[]).to_vec()).unwrap()
        });
        self.probe.lock().tile_resources.push(model);
        Ok(Some(()))
    }
}

/// Draws frames of `style` with `file_source` until the renderer's work
/// settles, and returns the last frame's mode.
fn render_until_settled(
    renderer: &mut TestRenderer,
    pool: &crate::exec::pool::Pool,
    style: &Arc<Style>,
    transform: &Transform,
    file_source: &Arc<dyn crate::storage::FileSource>,
) -> crate::render::events::RenderMode {
    let mut mode = None;
    for _ in 0..8 {
        let params = UpdateParameters {
            fade_duration: Some(Duration::ZERO),
            file_source: Some(Arc::clone(file_source)),
            ..update_parameters(Arc::clone(style), transform.view().clone(), MapMode::Continuous)
        };
        for event in renderer.frame(&Arc::new(params)) {
            if let RendererEvent::RenderFrameFinished { mode: frame_mode, .. } = event {
                mode = Some(frame_mode);
            }
        }
        pool.run_all();
    }
    mode.expect("a frame")
}

#[test]
fn a_draw_resource_loads_after_its_tile_draws_and_remakes_the_tiles_resources() {
    use crate::render::events::RenderMode;
    use crate::storage::stub_file_source::{ResponseType, StubFileSource};

    let probe = Arc::new(Mutex::new(ModelProbe::default()));
    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:model-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let source_probe = Arc::new(Mutex::new(SourceProbe::default()));
    let engine_src = DynamicSourceType::leak(style_src, Arc::new(StubSourceHandler { probe: source_probe })).unwrap();
    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_layer_plugin(ModelPlugin { probe: Arc::clone(&probe) }).unwrap();
    let registry = builder.build();
    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:model-src", "radius": 14 } },
                "layers": [{
                    "id": "models",
                    "type": "test:model",
                    "source": "s",
                    "source-layer": "pts",
                    "layout": { "model": ["concat", "https://example.com/", ["to-string", ["get", "r"]], ".glb"] }
                }]
            }"#,
        )
        .unwrap(),
    );

    let stub = Arc::new(StubFileSource::new(ResponseType::Manual));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&requests);
    stub.set_response(crate::storage::Kind::Plugin, move |resource| {
        recorded.lock().push(resource.url.clone());
        let mut response = crate::storage::Response::new();
        response.data = Some(Arc::new(b"car".to_vec()));
        Some(response)
    });
    let file_source: Arc<dyn crate::storage::FileSource> = Arc::<StubFileSource>::clone(&stub);

    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    // The tile draws while its file loads, and the map hasn't loaded yet.
    let mode = render_until_settled(&mut renderer, &pool, &style, &transform, &file_source);
    assert_eq!(probe.lock().tile_resources.first(), Some(&None), "the tile draws before its file arrives");
    assert_eq!(mode, RenderMode::Partial);

    stub.respond_to_all();
    let mode = render_until_settled(&mut renderer, &pool, &style, &transform, &file_source);
    {
        let recorded = probe.lock();
        assert_eq!(*requests.lock(), ["https://example.com/14.glb"]);
        assert_eq!(recorded.decoded, [(0, "https://example.com/14.glb".to_owned())]);
        assert_eq!(
            recorded.tile_resources.last(),
            Some(&Some("car".to_owned())),
            "the tile's resources are made again"
        );
        assert!(recorded.weak_handles.last().unwrap().is_alive(), "tile still holds the resource");
    }
    assert_eq!(mode, RenderMode::Full);

    // Clearing the style drops the tile and releases the resource.
    let empty_style =
        Arc::new(Style::from_json(registry.style(), r#"{ "version": 8, "sources": {}, "layers": [] }"#).unwrap());
    render_until_settled(&mut renderer, &pool, &empty_style, &transform, &file_source);
    assert!(!probe.lock().weak_handles.last().unwrap().is_alive(), "resource drops when no tile holds it");
}

#[test]
fn literal_match_over_file_url_is_trusted() {
    use crate::render::events::RenderMode;
    use crate::storage::stub_file_source::{ResponseType, StubFileSource};

    let probe_match = Arc::new(Mutex::new(ModelProbe::default()));
    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:model-src-match", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();
    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_layer_plugin(ModelPlugin { probe: Arc::clone(&probe_match) }).unwrap();
    let registry = builder.build();

    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:model-src-match", "radius": 14 } },
                "layers": [{
                    "id": "models",
                    "type": "test:model",
                    "source": "s",
                    "source-layer": "pts",
                    "layout": {
                        "model": ["match", ["get", "r"], 14, "file:///models/car.glb", "file:///models/fallback.glb"]
                    }
                }]
            }"#,
        )
        .unwrap(),
    );

    let stub = Arc::new(StubFileSource::new(ResponseType::Synchronous));
    stub.set_response(crate::storage::Kind::Plugin, |resource| {
        let mut response = crate::storage::Response::new();
        response.data = Some(Arc::new(resource.url.as_bytes().to_vec()));
        Some(response)
    });
    let file_source: Arc<dyn crate::storage::FileSource> = Arc::<StubFileSource>::clone(&stub);
    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    let mode = render_until_settled(&mut renderer, &pool, &style, &transform, &file_source);
    assert_eq!(mode, RenderMode::Full);
    assert_eq!(
        probe_match.lock().tile_resources.last(),
        Some(&Some("file:///models/car.glb".to_owned())),
        "style-authored match over file:// literals must be allowed"
    );
}

// -- Layout resources --

#[derive(Default)]
struct LayoutModelProbe {
    decoded: Vec<(u32, String)>,
    seen_in_layout: Vec<Option<String>>,
    seen_in_draw: Vec<Option<String>>,
}

struct LayoutModelPlugin {
    probe: Arc<Mutex<LayoutModelProbe>>,
}

struct LayoutModelInstance {
    probe: Arc<Mutex<LayoutModelProbe>>,
}

const LAYOUT_MODEL_PROPERTIES: &[mln_plugin::PropertyDesc<'static>] = &[mln_plugin::PropertyDesc::resource_kind(
    "model",
    "",
    mln_plugin::ResourceUse::LAYOUT.union(mln_plugin::ResourceUse::DRAW),
    9,
)];

impl mln_plugin::LayerPlugin for LayoutModelPlugin {
    type Instance = LayoutModelInstance;

    fn desc(&self) -> mln_plugin::LayerDesc<'_> {
        mln_plugin::LayerDesc {
            name: "test:layout-model",
            input: mln_plugin::LayerInput::GeometryTiles,
            tile_order: mln_plugin::TileOrder::ById,
            terrain_mode: mln_plugin::TerrainMode::Flat,
            is_volume: false,
            properties: LAYOUT_MODEL_PROPERTIES,
        }
    }

    fn create_instance(&self, _evaluated: mln_plugin::EvaluatedLayer<'_>) -> mln_plugin::Result<LayoutModelInstance> {
        Ok(LayoutModelInstance { probe: Arc::clone(&self.probe) })
    }

    fn decode_resource(
        &self,
        cx: &mln_plugin::ResourceDecodeCx<'_>,
        out: &mut mln_plugin::ResourceBuilder<'_>,
    ) -> mln_plugin::Result<()> {
        self.probe.lock().decoded.push((cx.kind(), cx.url().to_owned()));
        let text = std::str::from_utf8(cx.bytes()).map_err(|_| mln_plugin::Error::invalid_argument("not UTF-8"))?;
        out.set_layout(format!("bbox:{text}").as_bytes())?;
        out.add_buffer(format!("mesh:{text}").as_bytes())?;
        Ok(())
    }

    fn build_tile_geometry(
        &self,
        cx: &mut mln_plugin::TileBuildCx<'_>,
        out: &mut mln_plugin::TileGeometryBuilder<'_>,
    ) -> mln_plugin::Result<()> {
        for feature in 0..cx.feature_count() {
            cx.load_feature(feature)?;
            cx.eval_draw_resource(0, 0, true)?;
            let layout_text =
                cx.eval_layout_resource(0, 0, true)?.map(|r| String::from_utf8(r.bytes.to_vec()).unwrap());
            self.probe.lock().seen_in_layout.push(layout_text.clone());
            if let Some(text) = layout_text {
                out.set_metadata(text.as_bytes())?;
            }
        }
        Ok(())
    }
}

impl mln_plugin::LayerInstance for LayoutModelInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: mln_plugin::EvaluateCx<'_>) -> mln_plugin::Evaluation {
        mln_plugin::Evaluation::passes(mln_plugin::RenderPasses::TRANSLUCENT)
    }

    fn create_tile_resources(
        &mut self,
        cx: &mut mln_plugin::TileCx<'_>,
        _previous: Option<&mut ()>,
    ) -> mln_plugin::Result<Option<()>> {
        let draw = cx.resource(0).map(|r| String::from_utf8(r.buffer(0).unwrap_or(&[]).to_vec()).unwrap());
        self.probe.lock().seen_in_draw.push(draw);
        Ok(Some(()))
    }
}

#[test]
fn layout_resources_wait_for_decode_once_and_supply_draw() {
    use crate::render::events::RenderMode;
    use crate::storage::stub_file_source::{ResponseType, StubFileSource};

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:layout-model-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let decl_probe = Arc::new(Mutex::new(LayoutModelProbe::default()));
    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_layer_plugin(LayoutModelPlugin { probe: Arc::clone(&decl_probe) }).unwrap();
    let registry = builder.build();

    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:layout-model-src", "radius": 7 } },
                "layers": [
                    {
                        "id": "decl",
                        "type": "test:layout-model",
                        "source": "s",
                        "source-layer": "pts",
                        "layout": { "model": "https://example.com/tree.glb" }
                    }
                ]
            }"#,
        )
        .unwrap(),
    );

    let stub = Arc::new(StubFileSource::new(ResponseType::Manual));
    stub.set_response(crate::storage::Kind::Plugin, |_| {
        let mut response = crate::storage::Response::new();
        response.data = Some(Arc::new(b"oak".to_vec()));
        Some(response)
    });
    let file_source: Arc<dyn crate::storage::FileSource> = Arc::<StubFileSource>::clone(&stub);
    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    // Tile waits for layout resources before calling build_tile_geometry.
    let mode = render_until_settled(&mut renderer, &pool, &style, &transform, &file_source);
    assert_eq!(mode, RenderMode::Partial);
    assert!(decl_probe.lock().seen_in_layout.is_empty(), "layout waits for declarative resource");

    // Once files arrive, it decodes once and supplies both layout bytes and draw buffers.
    stub.respond_to_all();
    let mode = render_until_settled(&mut renderer, &pool, &style, &transform, &file_source);
    assert_eq!(mode, RenderMode::Full);
    assert_eq!(decl_probe.lock().decoded, [(9, "https://example.com/tree.glb".to_owned())]);
    assert_eq!(decl_probe.lock().seen_in_layout, [Some("bbox:oak".to_owned())]);
    assert_eq!(decl_probe.lock().seen_in_draw.last(), Some(&Some("mesh:oak".to_owned())));
}

#[derive(Default)]
struct PaintResourceProbe {
    decoded: Vec<(u32, String)>,
    seen_paint: Vec<Option<String>>,
}

struct PaintResourcePlugin {
    probe: Arc<Mutex<PaintResourceProbe>>,
}

struct PaintResourceInstance {
    probe: Arc<Mutex<PaintResourceProbe>>,
}

const PAINT_RESOURCE_PROPS: &[mln_plugin::PropertyDesc<'static>] =
    &[mln_plugin::PropertyDesc::paint_resource_kind("model", "", 13)];

impl mln_plugin::LayerPlugin for PaintResourcePlugin {
    type Instance = PaintResourceInstance;

    fn desc(&self) -> mln_plugin::LayerDesc<'_> {
        mln_plugin::LayerDesc {
            name: "test:paint-resource-layer",
            input: mln_plugin::LayerInput::Frame,
            tile_order: mln_plugin::TileOrder::ById,
            terrain_mode: mln_plugin::TerrainMode::Flat,
            is_volume: false,
            properties: PAINT_RESOURCE_PROPS,
        }
    }

    fn create_instance(&self, _evaluated: mln_plugin::EvaluatedLayer<'_>) -> mln_plugin::Result<Self::Instance> {
        Ok(PaintResourceInstance { probe: Arc::clone(&self.probe) })
    }

    fn decode_resource(
        &self,
        cx: &mln_plugin::ResourceDecodeCx<'_>,
        out: &mut mln_plugin::ResourceBuilder<'_>,
    ) -> mln_plugin::Result<()> {
        self.probe.lock().decoded.push((cx.kind(), cx.url().to_owned()));
        let text = std::str::from_utf8(cx.bytes()).map_err(|_| mln_plugin::Error::invalid_argument("not utf8"))?;
        out.add_buffer(format!("p:{text}").as_bytes())?;
        Ok(())
    }
}

impl mln_plugin::LayerInstance for PaintResourceInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: mln_plugin::EvaluateCx<'_>) -> mln_plugin::Evaluation {
        mln_plugin::Evaluation::passes(mln_plugin::RenderPasses::TRANSLUCENT)
    }

    fn prepare(&mut self, cx: &mut mln_plugin::PrepareCx<'_, ()>, _out: &mut mln_plugin::Draws<'_>) {
        let paint = cx.paint_resource(0).map(|r| String::from_utf8(r.buffer(0).unwrap_or(&[]).to_vec()).unwrap());
        self.probe.lock().seen_paint.push(paint);
    }
}

#[test]
fn paint_resources_load_switch_hide_and_retry_on_new_still() {
    use crate::render::events::RenderMode;
    use crate::storage::stub_file_source::{ResponseType, StubFileSource};

    let probe = Arc::new(Mutex::new(PaintResourceProbe::default()));
    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_layer_plugin(PaintResourcePlugin { probe: Arc::clone(&probe) }).unwrap();
    let registry = builder.build();

    let style_with = |visibility: &str, model: &str| {
        Arc::new(
            Style::from_json(
                registry.style(),
                &format!(
                    r#"{{
                        "version": 8,
                        "sources": {{}},
                        "layers": [{{
                            "id": "puck",
                            "type": "test:paint-resource-layer",
                            "layout": {{ "visibility": "{visibility}" }},
                            "paint": {{ "model": "{model}" }}
                        }}]
                    }}"#
                ),
            )
            .unwrap(),
        )
    };

    let fail_down = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let fail_down_cb = Arc::clone(&fail_down);
    let stub = Arc::new(StubFileSource::new(ResponseType::Manual));
    stub.set_response(crate::storage::Kind::Plugin, move |resource| {
        let mut response = crate::storage::Response::new();
        if resource.url.contains("down") && fail_down_cb.load(std::sync::atomic::Ordering::Relaxed) {
            response.error = Some(Box::new(crate::storage::response::ResourceError {
                reason: crate::storage::response::Reason::Connection,
                message: "connection failed".to_owned(),
                retry_after: None,
            }));
            return Some(response);
        }
        let body = if resource.url.contains("puck") {
            b"puck".to_vec()
        } else if resource.url.contains("ring") {
            b"ring".to_vec()
        } else {
            b"recovered".to_vec()
        };
        response.data = Some(Arc::new(body));
        Some(response)
    });
    let file_source: Arc<dyn crate::storage::FileSource> = Arc::<StubFileSource>::clone(&stub);
    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    // Hidden layer fetches nothing and renders Full immediately.
    let hidden = style_with("none", "https://example.com/puck.glb");
    assert_eq!(render_until_settled(&mut renderer, &pool, &hidden, &transform, &file_source), RenderMode::Full);
    assert!(probe.lock().decoded.is_empty(), "hidden layer loads nothing");

    // Visible layer fetches its paint resource and stays Partial until it settles.
    let visible = style_with("visible", "https://example.com/puck.glb");
    assert_eq!(render_until_settled(&mut renderer, &pool, &visible, &transform, &file_source), RenderMode::Partial);
    stub.respond_to_all();
    assert_eq!(render_until_settled(&mut renderer, &pool, &visible, &transform, &file_source), RenderMode::Full);
    assert_eq!(probe.lock().seen_paint.last(), Some(&Some("p:puck".to_owned())));

    // Switching the paint URL loads the new file without a transition.
    let switched = style_with("visible", "https://example.com/ring.glb");
    assert_eq!(render_until_settled(&mut renderer, &pool, &switched, &transform, &file_source), RenderMode::Partial);
    stub.respond_to_all();
    assert_eq!(render_until_settled(&mut renderer, &pool, &switched, &transform, &file_source), RenderMode::Full);
    assert_eq!(probe.lock().seen_paint.last(), Some(&Some("p:ring".to_owned())));

    // A transient failure in one still image request retries on the next still request.
    let down_style = style_with("visible", "https://example.com/down.glb");
    let still1 = UpdateParameters {
        fade_duration: Some(Duration::ZERO),
        file_source: Some(Arc::clone(&file_source)),
        still_image_request: true,
        still_image_request_id: 1,
        ..update_parameters(Arc::clone(&down_style), transform.view().clone(), MapMode::Static)
    };
    let (rendered, _) = renderer.try_frame(&Arc::new(still1.clone()));
    assert!(!rendered, "first still waits on down.glb");
    stub.respond_to_all();
    let (_, fail_events) = renderer.try_frame(&Arc::new(still1));
    assert!(fail_events.iter().any(|e| matches!(e, RendererEvent::ResourceError(_))));

    fail_down.store(false, std::sync::atomic::Ordering::Relaxed);
    let still2 = UpdateParameters {
        fade_duration: Some(Duration::ZERO),
        file_source: Some(Arc::clone(&file_source)),
        still_image_request: true,
        still_image_request_id: 2,
        ..update_parameters(Arc::clone(&down_style), transform.view().clone(), MapMode::Static)
    };
    let (rendered, _) = renderer.try_frame(&Arc::new(still2.clone()));
    assert!(!rendered, "second still retries down.glb");
    stub.respond_to_all();
    let mut final_events = Vec::new();
    for _ in 0..8 {
        let (rendered, step) = renderer.try_frame(&Arc::new(still2.clone()));
        final_events.extend(step);
        if rendered {
            break;
        }
        pool.run_all();
    }
    assert!(
        final_events.iter().any(|e| matches!(e, RendererEvent::RenderFrameFinished { mode: RenderMode::Full, .. }))
    );
    assert_eq!(probe.lock().seen_paint.last(), Some(&Some("p:recovered".to_owned())));
}
