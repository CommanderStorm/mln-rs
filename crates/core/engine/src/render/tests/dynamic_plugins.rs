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
        reports_content_elevation: false,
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
            transitions: true,
        }],
        reports_content_elevation: false,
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
                transitions: true,
            }],
            reports_content_elevation: false,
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
            properties: MODEL_PROPERTIES,
            ..mln_plugin::LayerDesc::default()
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
            properties: LAYOUT_MODEL_PROPERTIES,
            ..mln_plugin::LayerDesc::default()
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
            properties: PAINT_RESOURCE_PROPS,
            ..mln_plugin::LayerDesc::default()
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

#[test]
fn feature_state_change_updates_dynamic_paint_binders_and_signals_tile_paint_change() {
    use mln_style::feature::Value as FeatureValue;
    use mln_style::hash::HashMap;

    #[derive(Default)]
    struct FsProbe {
        eval_count: usize,
        paint_changes: Vec<bool>,
    }

    struct FsHandler(Arc<Mutex<FsProbe>>);
    struct FsInstance(Arc<Mutex<FsProbe>>);

    impl DynamicLayerHandler for FsHandler {
        fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(FsInstance(Arc::clone(&self.0)))
        }

        fn build_bucket(&self, cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, Error> {
            let source_layer = cx.source_layer()?;
            let mut bucket = DynamicBucket::default();
            let mut count = 0usize;
            for &idx in cx.selected_features() {
                let feature = source_layer.feature(idx)?;
                count += 1;
                cx.populate_binders(idx, &feature, count);
            }
            bucket.add_vertices(vec![0u8; count * 8], count, 8);
            bucket.add_indexes((0..count as u16).collect());
            bucket.ranges.push(DrawRange::indexes(count));
            bucket.binders = cx.take_binders();
            Ok(Some(bucket))
        }
    }

    impl DynamicLayerInstance for FsInstance {
        fn evaluate(&mut self, _cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
            self.0.lock().eval_count += 1;
            Evaluation::TRANSLUCENT
        }

        fn tile(
            &mut self,
            _cx: &mut DynamicTileCx<'_, '_>,
            _tile: &DynamicFrameTile<'_>,
            _previous: Option<Box<dyn Any>>,
        ) -> Option<Box<dyn Any>> {
            Some(Box::new(()))
        }

        fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, tiles: &[DynamicFrameTile<'_>], _out: &mut Draws) {
            for tile in tiles {
                let changes = cx.take_tile_changes(&tile.id());
                self.0.lock().paint_changes.push(changes.paint);
            }
        }
    }

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:fs-wake-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let style_layer = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:fs-wake-layer", source: SourceKind::Geometry, from_json: true },
        properties: vec![DynamicPropertyDesc {
            name: "alpha",
            scope: PropertyScope::Paint,
            data_driven: true,
            default: DynamicDefault::Float(1.0),
            attribute: Some("a_alpha"),
            paint_lays_out: false,
            resource: None,
            transitions: false,
        }],
        reports_content_elevation: false,
    })
    .unwrap();
    let probe = Arc::new(Mutex::new(FsProbe::default()));
    let engine_layer =
        DynamicLayerType::leak(DynamicLayerConfig::new(style_layer), Arc::new(FsHandler(Arc::clone(&probe))));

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
                "transition": { "duration": 0 },
                "sources": { "s": { "type": "test:fs-wake-src" } },
                "layers": [{
                    "id": "fs-layer",
                    "type": "test:fs-wake-layer",
                    "source": "s",
                    "source-layer": "pts",
                    "paint": { "alpha": ["case", ["boolean", ["feature-state", "active"], false], 1.0, 0.2] }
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

    let t0 = crate::tests::start_time();
    // Drive frames until the tile is built and prepared.
    for i in 0..4u64 {
        render_frame(&mut renderer, &style, &transform, MapMode::Continuous, Some(t0 + Duration::from_millis(i * 16)));
        pool.run_all();
    }
    assert_eq!(probe.lock().eval_count, 1);
    probe.lock().paint_changes.clear();

    // Update feature state for source "s": tile paint binders update in place
    // and report `changes.paint == true` without re-evaluating the whole layer.
    let mut state_map = FeatureState::new();
    state_map.insert("active".to_owned(), FeatureValue::Bool(true));
    let mut by_feature = HashMap::default();
    by_feature.insert("1".to_owned(), state_map);
    let mut by_layer = HashMap::default();
    by_layer.insert("pts".to_owned(), by_feature);
    let mut by_source = std::collections::BTreeMap::new();
    by_source.insert("s".to_owned(), crate::source::source_state::SourceFeatureStates::new(by_layer));

    let params = UpdateParameters {
        time_point: Some(t0 + Duration::from_millis(80)),
        fade_duration: Some(Duration::ZERO),
        feature_states: Arc::new(by_source),
        ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
    };
    renderer.frame(&Arc::new(params));
    assert_eq!(
        probe.lock().eval_count,
        1,
        "per-tile feature-state updates should not invalidate whole-layer evaluation"
    );
    assert!(
        probe.lock().paint_changes.iter().any(|&changed| changed),
        "feature-state change must mark affected dynamic tile paint binders changed"
    );
}

#[test]
fn prepare_request_repaint_and_repaint_after_drive_frames() {
    #[derive(Clone, Copy)]
    enum Mode {
        Immediate,
        After(Duration),
        Idle,
    }

    struct PrepRepaintProbe {
        mode: Mode,
        eval_count: usize,
        prepare_count: usize,
    }

    struct PrepRepaintHandler(Arc<Mutex<PrepRepaintProbe>>);
    struct PrepRepaintInstance(Arc<Mutex<PrepRepaintProbe>>);

    impl DynamicLayerHandler for PrepRepaintHandler {
        fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(PrepRepaintInstance(Arc::clone(&self.0)))
        }
    }

    impl DynamicLayerInstance for PrepRepaintInstance {
        fn evaluate(&mut self, _cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
            self.0.lock().eval_count += 1;
            // Intentionally return no repaint here; `prepare()` drives repaints.
            Evaluation::TRANSLUCENT
        }

        fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, _tiles: &[DynamicFrameTile<'_>], _out: &mut Draws) {
            let mode = {
                let mut p = self.0.lock();
                p.prepare_count += 1;
                p.mode
            };
            match mode {
                Mode::Immediate => cx.request_repaint(),
                Mode::After(delay) => cx.request_repaint_after(delay),
                Mode::Idle => {}
            }
        }
    }

    let probe = Arc::new(Mutex::new(PrepRepaintProbe { mode: Mode::Immediate, eval_count: 0, prepare_count: 0 }));
    let style_layer = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:prep-repaint", source: SourceKind::None, from_json: true },
        properties: vec![],
        reports_content_elevation: false,
    })
    .unwrap();
    let engine_layer =
        DynamicLayerType::leak(DynamicLayerConfig::new(style_layer), Arc::new(PrepRepaintHandler(Arc::clone(&probe))));

    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_layer_type(engine_layer).unwrap();
    let registry = builder.build();

    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{"version":8,"transition":{"duration":0},"sources":{},"layers":[{"id":"pr","type":"test:prep-repaint"}]}"#,
        )
        .unwrap(),
    );
    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    let t0 = crate::tests::start_time();
    let (needs_0, at_0) = render_frame(&mut renderer, &style, &transform, MapMode::Continuous, Some(t0));
    assert!(needs_0, "request_repaint() in prepare must set needs_repaint");
    assert_eq!(at_0, None);
    assert_eq!(probe.lock().eval_count, 1);

    // Switch to delayed repaint from prepare: next frame must re-evaluate (due to previous immediate repaint)
    // and report repaint_at = Some(t1 + 100ms).
    let t1 = t0 + Duration::from_millis(16);
    probe.lock().mode = Mode::After(Duration::from_millis(100));
    let (needs_1, at_1) = render_frame(&mut renderer, &style, &transform, MapMode::Continuous, Some(t1));
    assert!(!needs_1);
    assert_eq!(at_1, Some(t1 + Duration::from_millis(100)));
    assert_eq!(probe.lock().eval_count, 2);

    // Before the deadline: evaluate must NOT run, deadline stays scheduled.
    let t2 = t1 + Duration::from_millis(50);
    probe.lock().mode = Mode::Idle;
    let (needs_2, at_2) = render_frame(&mut renderer, &style, &transform, MapMode::Continuous, Some(t2));
    assert!(!needs_2);
    assert_eq!(at_2, Some(t1 + Duration::from_millis(100)));
    assert_eq!(probe.lock().eval_count, 2);

    // At the deadline: evaluate runs and clears the schedule.
    let t3 = t1 + Duration::from_millis(100);
    let (needs_3, at_3) = render_frame(&mut renderer, &style, &transform, MapMode::Continuous, Some(t3));
    assert!(!needs_3);
    assert_eq!(at_3, None);
    assert_eq!(probe.lock().eval_count, 3);
}

#[test]
fn reads_style_images_triggers_missing_event_and_exposes_cpu_images() {
    use mln_style::bitmap::PremultipliedImage;
    use mln_style::image::StyleImage;

    #[derive(Default)]
    struct ImgProbe {
        builds: usize,
        seen_versions: Vec<u64>,
        seen_pixels: Vec<Option<Vec<u8>>>,
    }

    struct ImgHandler(Arc<Mutex<ImgProbe>>);
    struct ImgInstance(Arc<Mutex<ImgProbe>>);

    impl DynamicLayerHandler for ImgHandler {
        fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(ImgInstance(Arc::clone(&self.0)))
        }

        fn build_bucket(&self, cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, Error> {
            self.0.lock().builds += 1;
            cx.depend_on_image("anim-sheet");
            let mut bucket = DynamicBucket::default();
            bucket.add_vertices(vec![0u8; 16], 1, 16);
            bucket.add_indexes(vec![0]);
            bucket.ranges.push(DrawRange::indexes(1));
            bucket.binders = cx.take_binders();
            Ok(Some(bucket))
        }
    }

    impl DynamicLayerInstance for ImgInstance {
        fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, _tiles: &[DynamicFrameTile<'_>], _out: &mut Draws) {
            let mut p = self.0.lock();
            p.seen_versions.push(cx.images.images_version());
            p.seen_pixels.push(cx.images.image("anim-sheet").map(|img| img.image.data.clone()));
        }
    }

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:img-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let style_layer = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:img-layer", source: SourceKind::Geometry, from_json: true },
        properties: vec![],
        reports_content_elevation: false,
    })
    .unwrap();
    let probe = Arc::new(Mutex::new(ImgProbe::default()));
    let mut config = DynamicLayerConfig::new(style_layer);
    config.reads_style_images = true;
    let engine_layer = DynamicLayerType::leak(config, Arc::new(ImgHandler(Arc::clone(&probe))));

    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_dynamic_layer_type(engine_layer).unwrap();
    let registry = builder.build();

    let mut style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:img-src" } },
                "layers": [{
                    "id": "imgs",
                    "type": "test:img-layer",
                    "source": "s",
                    "source-layer": "pts"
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

    let mut missing_events = Vec::new();
    for _ in 0..4 {
        let params = UpdateParameters {
            sprite_loaded: true,
            fade_duration: Some(Duration::ZERO),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
        };
        for ev in renderer.frame(&Arc::new(params)) {
            if let RendererEvent::StyleImageMissing(id) = ev {
                missing_events.push(id);
            }
        }
        pool.run_all();
    }
    assert!(
        missing_events.iter().any(|id| id == "anim-sheet"),
        "depend_on_image must trigger StyleImageMissing when absent; got {missing_events:?}"
    );
    let builds_before_add = probe.lock().builds;

    // Now add the missing style image; the tile must relayout and prepare must see the pixels.
    let pixels = vec![10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255];
    let mut bitmap = PremultipliedImage::new(Size::new(2, 2));
    bitmap.data.copy_from_slice(&pixels);
    let img =
        StyleImage::new("anim-sheet".to_owned(), bitmap, 2.0, true, Vec::new(), Vec::new(), None, None, None).unwrap();
    let mut next_style = (*style).clone();
    next_style.apply(mln_style::Edit::AddImage(Arc::new(img))).unwrap();
    style = Arc::new(next_style);
    for _ in 0..4 {
        let params = UpdateParameters {
            sprite_loaded: true,
            fade_duration: Some(Duration::ZERO),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
        };
        renderer.frame(&Arc::new(params));
        pool.run_all();
    }

    let p = probe.lock();
    assert!(p.builds > builds_before_add, "adding depended-on image must trigger tile relayout");
    assert!(p.seen_versions.iter().any(|&v| v >= 1), "images_version must reflect added image");
    assert!(
        p.seen_pixels.iter().any(|px| px.as_ref() == Some(&pixels)),
        "PrepareCx must expose exact premultiplied pixels of the added style image"
    );
}

#[test]
fn map_time_point_ns_matches_frame_clock_and_shared_epoch() {
    use crate::map::Map;
    use crate::map::options::MapOptions;

    let pool = crate::exec::pool::Pool::local();
    let registry = RegistryBuilder::new().build();
    let map = Map::new(MapOptions::default(), registry, &pool).unwrap();
    let now_before = mln_style::time::clock_now_ns();
    let map_now = map.time_point_ns();
    let now_after = mln_style::time::clock_now_ns();
    assert!(
        map_now >= now_before && map_now <= now_after,
        "map.time_point_ns() ({map_now}) should sit within [{now_before}, {now_after}]"
    );

    // Held frame clock overrides time_point_ns() deterministically.
    let held = crate::tests::start_time() + Duration::from_secs(5);
    map.frame_clock().hold(Some(held));
    assert_eq!(map.time_point_ns(), mln_style::time::instant_to_ns(held));
}

#[test]
fn dynamic_placement_collides_by_sort_key_overlap_and_cross_tile_key() {
    use crate::layer::dynamic::{DynamicCollisionItem, DynamicPlacementState};
    use crate::layer::render_layer::DynamicPlacementParams;
    use crate::placement::Overlap;

    #[derive(Default)]
    struct PlacementProbe {
        states_by_layer: mln_style::hash::HashMap<String, Vec<DynamicPlacementState>>,
        versions_by_layer: mln_style::hash::HashMap<String, u64>,
        collision_shape_count: usize,
    }

    struct PlacingHandler {
        probe: Arc<Mutex<PlacementProbe>>,
    }

    struct PlacingInstance {
        layer_id: String,
        probe: Arc<Mutex<PlacementProbe>>,
    }

    impl DynamicLayerHandler for PlacingHandler {
        fn create_instance(&self, values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(PlacingInstance { layer_id: values.evaluated.style.id.clone(), probe: Arc::clone(&self.probe) })
        }

        fn build_bucket(&self, cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, Error> {
            let is_top = cx.layers().iter().any(|l| l.style.id == "top");
            let mut bucket = DynamicBucket::default();
            if is_top {
                // Single box at tile center (4096, 4096), colliding with bottom's center items.
                bucket.collision_items.push(DynamicCollisionItem {
                    anchor: [4096.0, 4096.0],
                    elevation: 0.0,
                    base_box_px: [-12.0, -12.0, 12.0, 12.0],
                    sort_key: 0.0,
                    cross_tile_key: 0,
                    feature_index: 0,
                });
            } else {
                // Item 0: center, sort_key 20.0 (loses to item 1)
                bucket.collision_items.push(DynamicCollisionItem {
                    anchor: [4096.0, 4096.0],
                    elevation: 0.0,
                    base_box_px: [-12.0, -12.0, 12.0, 12.0],
                    sort_key: 20.0,
                    cross_tile_key: 0,
                    feature_index: 0,
                });
                // Item 1: center, sort_key 5.0 (wins within bottom layer)
                bucket.collision_items.push(DynamicCollisionItem {
                    anchor: [4096.0, 4096.0],
                    elevation: 0.0,
                    base_box_px: [-12.0, -12.0, 12.0, 12.0],
                    sort_key: 5.0,
                    cross_tile_key: 0,
                    feature_index: 1,
                });
                // Item 2: distant, cross_tile_key 999 (places)
                bucket.collision_items.push(DynamicCollisionItem {
                    anchor: [2048.0, 2048.0],
                    elevation: 0.0,
                    base_box_px: [-8.0, -8.0, 8.0, 8.0],
                    sort_key: 1.0,
                    cross_tile_key: 999,
                    feature_index: 2,
                });
                // Item 3: another distant location with the SAME cross_tile_key 999 (deduped)
                bucket.collision_items.push(DynamicCollisionItem {
                    anchor: [6144.0, 6144.0],
                    elevation: 0.0,
                    base_box_px: [-8.0, -8.0, 8.0, 8.0],
                    sort_key: 2.0,
                    cross_tile_key: 999,
                    feature_index: 3,
                });
            }
            Ok(Some(bucket))
        }
    }

    impl DynamicLayerInstance for PlacingInstance {
        fn evaluate(&mut self, cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
            let is_top = self.layer_id == "top";
            let overlap = match cx.evaluated.paint.get(0).and_then(|v| v.uniform_str()).unwrap_or("never") {
                "always" => Overlap::Always,
                "cooperative" => Overlap::Cooperative,
                _ => Overlap::Never,
            };
            let ignore_placement = cx
                .evaluated
                .paint
                .get(1)
                .and_then(mln_style::layer::dynamic::DynamicEvaluated::uniform_bool)
                .unwrap_or(false);
            Evaluation {
                draws: true,
                reads_collision_shapes: is_top,
                placement: Some(DynamicPlacementParams { overlap, ignore_placement, ..Default::default() }),
                ..Evaluation::TRANSLUCENT
            }
        }

        fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, tiles: &[DynamicFrameTile<'_>], _out: &mut Draws) {
            let mut p = self.probe.lock();
            if self.layer_id == "top" {
                p.collision_shape_count = cx.frame.collision_shapes().len();
            }
            for t in tiles {
                if let DynamicTileData::Geometry { bucket, .. } = t.data() {
                    p.states_by_layer.insert(self.layer_id.clone(), bucket.placement_states.clone());
                    p.versions_by_layer.insert(self.layer_id.clone(), bucket.placement_version);
                }
            }
        }
    }

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:place-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let style_layer = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:place-layer", source: SourceKind::Geometry, from_json: true },
        properties: vec![
            DynamicPropertyDesc {
                name: "role",
                scope: PropertyScope::Layout,
                data_driven: false,
                default: DynamicDefault::String("bottom"),
                attribute: None,
                paint_lays_out: false,
                resource: None,
                transitions: false,
            },
            DynamicPropertyDesc {
                name: "overlap",
                scope: PropertyScope::Paint,
                data_driven: false,
                default: DynamicDefault::String("never"),
                attribute: None,
                paint_lays_out: false,
                resource: None,
                transitions: false,
            },
            DynamicPropertyDesc {
                name: "ignore-placement",
                scope: PropertyScope::Paint,
                data_driven: false,
                default: DynamicDefault::Bool(false),
                attribute: None,
                paint_lays_out: false,
                resource: None,
                transitions: false,
            },
        ],
        reports_content_elevation: false,
    })
    .unwrap();
    let probe = Arc::new(Mutex::new(PlacementProbe::default()));
    let mut config = DynamicLayerConfig::new(style_layer);
    config.participates_in_placement = true;
    let engine_layer = DynamicLayerType::leak(config, Arc::new(PlacingHandler { probe: Arc::clone(&probe) }));

    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_dynamic_layer_type(engine_layer).unwrap();
    let registry = builder.build();

    let make_style = |bottom_overlap: &str, top_overlap: &str, top_ignore: bool| {
        Arc::new(
            Style::from_json(
                registry.style(),
                &format!(
                    r#"{{
                        "version": 8,
                        "sources": {{ "s": {{ "type": "test:place-src" }} }},
                        "layers": [
                            {{
                                "id": "bottom",
                                "type": "test:place-layer",
                                "source": "s",
                                "source-layer": "pts",
                                "layout": {{ "role": "bottom" }},
                                "paint": {{ "overlap": "{bottom_overlap}" }}
                            }},
                            {{
                                "id": "top",
                                "type": "test:place-layer",
                                "source": "s",
                                "source-layer": "pts",
                                "layout": {{ "role": "top" }},
                                "paint": {{ "overlap": "{top_overlap}", "ignore-placement": {top_ignore} }}
                            }}
                        ]
                    }}"#
                ),
            )
            .unwrap(),
        )
    };

    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(256, 256), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(256, 256)).unwrap();
    transform.jump_to(&CameraOptions::default());

    let t0 = crate::tests::start_time();
    let mut step_index = 0u64;
    let mut step = |renderer: &mut TestRenderer, style: &Arc<Style>, transform: &Transform| {
        for _ in 0..4 {
            step_index += 1;
            let params = UpdateParameters {
                time_point: Some(t0 + Duration::from_secs(step_index)),
                fade_duration: Some(Duration::ZERO),
                ..update_parameters(Arc::clone(style), transform.view().clone(), MapMode::Continuous)
            };
            renderer.frame(&Arc::new(params));
            pool.run_all();
        }
    };

    // Case 1: Both Never, top does not ignore placement -> top blocks bottom's center items (0 and 1);
    // item 2 places; item 3 is deduplicated by cross_tile_key 999.
    let style = make_style("never", "never", false);
    step(&mut renderer, &style, &transform);
    {
        let p = probe.lock();
        let top = p.states_by_layer.get("top").expect("top states");
        let bot = p.states_by_layer.get("bottom").expect("bottom states");
        assert_eq!(top.len(), 1);
        assert!(top[0].placed && top[0].opacity == 1.0);
        assert_eq!(bot.len(), 4);
        assert!(!bot[0].placed, "top must block bottom item 0");
        assert!(!bot[1].placed, "top must block bottom item 1");
        assert!(bot[2].placed, "distant item 2 must place");
        assert!(!bot[3].placed, "item 3 sharing cross_tile_key 999 must be deduplicated");
        assert!(p.collision_shape_count >= 4, "reads_collision_shapes must expose dynamic tested shapes");
    }

    // Case 2: top ignores placement -> within bottom, sort_key 5.0 (item 1) wins over sort_key 20.0 (item 0).
    let style = make_style("never", "never", true);
    step(&mut renderer, &style, &transform);
    {
        let p = probe.lock();
        let bot = p.states_by_layer.get("bottom").expect("bottom states");
        assert!(!bot[0].placed, "item 0 (sort_key 20) must lose to item 1 (sort_key 5)");
        assert!(bot[1].placed, "item 1 (sort_key 5) must win when top ignores placement");
        assert!(bot[2].placed);
        assert!(!bot[3].placed);
    }

    // Case 3: Cooperative bottom vs Never top -> collides; vs Always top -> overlaps.
    let style = make_style("cooperative", "never", false);
    step(&mut renderer, &style, &transform);
    {
        let p = probe.lock();
        let bot = p.states_by_layer.get("bottom").expect("bottom states");
        assert!(!bot[1].placed, "Cooperative bottom must still collide with Never top");
    }

    let style = make_style("cooperative", "always", false);
    step(&mut renderer, &style, &transform);
    {
        let p = probe.lock();
        let bot = p.states_by_layer.get("bottom").expect("bottom states");
        assert!(bot[1].placed, "Cooperative bottom must overlap Always top");
        assert!(bot[0].placed, "Cooperative item 0 overlaps Cooperative item 1 and Always top");
    }

    // Case 4: Always bottom -> both center items place (item 3 still deduplicated by cross_tile_key).
    let style = make_style("always", "always", false);
    step(&mut renderer, &style, &transform);
    {
        let p = probe.lock();
        let bot = p.states_by_layer.get("bottom").expect("bottom states");
        assert!(bot[0].placed && bot[1].placed && bot[2].placed);
        assert!(!bot[3].placed, "cross_tile_key deduplication still applies under Overlap::Always");
    }
}

#[test]
fn dynamic_placement_continuous_fade_and_opacity_change() {
    use crate::layer::dynamic::{DynamicCollisionItem, DynamicPlacementState};
    use crate::layer::render_layer::DynamicPlacementParams;
    use crate::placement::Overlap;

    #[derive(Default)]
    struct FadeProbe {
        fades: Vec<f32>,
        states: Vec<DynamicPlacementState>,
        versions: Vec<u64>,
        opacity_changes: usize,
    }

    struct FadeHandler {
        probe: Arc<Mutex<FadeProbe>>,
    }

    struct FadeInstance {
        layer_id: String,
        probe: Arc<Mutex<FadeProbe>>,
    }

    impl DynamicLayerHandler for FadeHandler {
        fn create_instance(&self, values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(FadeInstance { layer_id: values.evaluated.style.id.clone(), probe: Arc::clone(&self.probe) })
        }

        fn build_bucket(&self, _cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, Error> {
            let mut bucket = DynamicBucket::default();
            bucket.collision_items.push(DynamicCollisionItem {
                anchor: [4096.0, 4096.0],
                elevation: 0.0,
                base_box_px: [-10.0, -10.0, 10.0, 10.0],
                sort_key: 1.0,
                cross_tile_key: 0,
                feature_index: 0,
            });
            Ok(Some(bucket))
        }
    }

    impl DynamicLayerInstance for FadeInstance {
        fn evaluate(&mut self, cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
            let block = cx
                .evaluated
                .paint
                .get(0)
                .and_then(mln_style::layer::dynamic::DynamicEvaluated::uniform_bool)
                .unwrap_or(false);
            let ignore_placement = self.layer_id == "blocker" && !block;
            Evaluation {
                draws: true,
                placement: Some(DynamicPlacementParams {
                    overlap: Overlap::Never,
                    ignore_placement,
                    ..Default::default()
                }),
                ..Evaluation::TRANSLUCENT
            }
        }

        fn tile(
            &mut self,
            _cx: &mut DynamicTileCx<'_, '_>,
            _tile: &DynamicFrameTile<'_>,
            previous: Option<Box<dyn Any>>,
        ) -> Option<Box<dyn Any>> {
            Some(previous.unwrap_or_else(|| Box::new(())))
        }

        fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, tiles: &[DynamicFrameTile<'_>], _out: &mut Draws) {
            if self.layer_id != "fader" {
                return;
            }
            let mut p = self.probe.lock();
            p.fades.push(cx.frame.placement_fade);
            for t in tiles {
                if cx.take_tile_changes(&t.id()).opacity {
                    p.opacity_changes += 1;
                }
                if let DynamicTileData::Geometry { bucket, .. } = t.data()
                    && let Some(&first) = bucket.placement_states.first()
                {
                    p.states.push(first);
                    p.versions.push(bucket.placement_version);
                }
            }
        }
    }

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:fade-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let style_layer = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:fade-layer", source: SourceKind::Geometry, from_json: true },
        properties: vec![
            DynamicPropertyDesc {
                name: "role",
                scope: PropertyScope::Layout,
                data_driven: false,
                default: DynamicDefault::String("fader"),
                attribute: None,
                paint_lays_out: false,
                resource: None,
                transitions: false,
            },
            DynamicPropertyDesc {
                name: "block",
                scope: PropertyScope::Paint,
                data_driven: false,
                default: DynamicDefault::Bool(false),
                attribute: None,
                paint_lays_out: false,
                resource: None,
                transitions: false,
            },
        ],
        reports_content_elevation: false,
    })
    .unwrap();
    let probe = Arc::new(Mutex::new(FadeProbe::default()));
    let mut config = DynamicLayerConfig::new(style_layer);
    config.participates_in_placement = true;
    let engine_layer = DynamicLayerType::leak(config, Arc::new(FadeHandler { probe: Arc::clone(&probe) }));

    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_dynamic_layer_type(engine_layer).unwrap();
    let registry = builder.build();

    let mut style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:fade-src" } },
                "layers": [
                    {
                        "id": "fader",
                        "type": "test:fade-layer",
                        "source": "s",
                        "source-layer": "pts",
                        "layout": { "role": "fader" }
                    },
                    {
                        "id": "blocker",
                        "type": "test:fade-layer",
                        "source": "s",
                        "source-layer": "pts",
                        "layout": { "role": "blocker" },
                        "paint": { "block": false }
                    }
                ]
            }"#,
        )
        .unwrap(),
    );

    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(256, 256), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(256, 256)).unwrap();
    transform.jump_to(&CameraOptions::default());

    let t0 = crate::tests::start_time();
    let fade_dur = Duration::from_millis(300);
    // Load and place fader initially at t0 (blocker has ignore_placement = true).
    for step_ms in [0u64, 0, 400, 400] {
        let params = UpdateParameters {
            time_point: Some(t0 + Duration::from_millis(step_ms)),
            fade_duration: Some(fade_dur),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
        };
        renderer.frame(&Arc::new(params));
        pool.run_all();
    }
    let version_placed = *probe.lock().versions.last().expect("placement version after initial placement");
    assert!(version_placed >= 1);

    // Enable `block` on the upper `"blocker"` layer: `"fader"` itself does NOT restyle, so its
    // live tile receives `BucketChanges::opacity` when placement hides its item!
    let mut next_style = (*style).clone();
    next_style
        .apply(mln_style::Edit::SetLayerProperty {
            layer: "blocker".to_owned(),
            name: "block".to_owned(),
            value: serde_json::json!(true),
        })
        .unwrap();
    style = Arc::new(next_style);
    // Trigger placement commit at t0 + 800ms (past the 300ms throttle window), then step to
    // t0 + 950ms (halfway through the 300ms fade).
    for step_ms in [800u64, 950] {
        let params = UpdateParameters {
            time_point: Some(t0 + Duration::from_millis(step_ms)),
            fade_duration: Some(fade_dur),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
        };
        renderer.frame(&Arc::new(params));
        pool.run_all();
    }

    let p = probe.lock();
    let last_state = *p.states.last().expect("state after hide");
    let last_version = *p.versions.last().expect("version after hide");
    assert!(!last_state.placed, "fader item must become unplaced once blocker activates");
    assert!(last_version > version_placed, "placement_version must increment when item state changes");
    assert!(p.opacity_changes >= 1, "placement state change on a live tile must signal BucketChanges::opacity");
    assert!(
        p.fades.iter().any(|&f| f > 0.0 && f < 1.0),
        "continuous mode must report intermediate placement_fade in (0, 1); got {:?}",
        p.fades
    );
}

#[test]
fn layout_resource_and_late_style_image_dependency_resolve_in_two_stages() {
    use crate::render::events::RenderMode;
    use crate::storage::stub_file_source::{ResponseType, StubFileSource};

    #[derive(Default)]
    struct StageProbe {
        seen_names: Vec<Option<String>>,
        prepared_images: Vec<Option<Vec<u8>>>,
    }

    struct StagePlugin(Arc<Mutex<StageProbe>>);
    struct StageInstance(Arc<Mutex<StageProbe>>);

    const STAGE_PROPS: &[mln_plugin::PropertyDesc<'static>] =
        &[mln_plugin::PropertyDesc::resource_kind("manifest", "", mln_plugin::ResourceUse::LAYOUT, 0)];

    impl mln_plugin::LayerPlugin for StagePlugin {
        type Instance = StageInstance;

        fn desc(&self) -> mln_plugin::LayerDesc<'_> {
            mln_plugin::LayerDesc {
                name: "test:two-stage-layer",
                input: mln_plugin::LayerInput::GeometryTiles,
                properties: STAGE_PROPS,
                reads_style_images: true,
                ..mln_plugin::LayerDesc::default()
            }
        }

        fn create_instance(&self, _evaluated: mln_plugin::EvaluatedLayer<'_>) -> mln_plugin::Result<Self::Instance> {
            Ok(StageInstance(Arc::clone(&self.0)))
        }

        fn decode_resource(
            &self,
            cx: &mln_plugin::ResourceDecodeCx<'_>,
            out: &mut mln_plugin::ResourceBuilder<'_>,
        ) -> mln_plugin::Result<()> {
            out.set_layout(cx.bytes())?;
            Ok(())
        }

        fn build_tile_geometry(
            &self,
            cx: &mut mln_plugin::TileBuildCx<'_>,
            out: &mut mln_plugin::TileGeometryBuilder<'_>,
        ) -> mln_plugin::Result<()> {
            for i in 0..cx.feature_count() {
                cx.load_feature(i)?;
                let name =
                    cx.eval_layout_resource(0, 0, true)?.map(|res| String::from_utf8(res.bytes.to_vec()).unwrap());
                if let Some(name) = &name {
                    cx.depend_on_image(name)?;
                    out.set_metadata(name.as_bytes())?;
                }
                self.0.lock().seen_names.push(name);
            }
            Ok(())
        }
    }

    impl mln_plugin::LayerInstance for StageInstance {
        type TileResources = ();

        fn evaluate(&mut self, _cx: mln_plugin::EvaluateCx<'_>) -> mln_plugin::Evaluation {
            mln_plugin::Evaluation::passes(mln_plugin::RenderPasses::TRANSLUCENT)
        }

        fn prepare(&mut self, cx: &mut mln_plugin::PrepareCx<'_, ()>, _out: &mut mln_plugin::Draws<'_>) {
            if cx.tile_count() > 0 {
                let pixels = cx.style_image_pixels("late-badge").map(<[u8]>::to_vec);
                self.0.lock().prepared_images.push(pixels);
            }
        }
    }

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:two-stage-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let probe = Arc::new(Mutex::new(StageProbe::default()));
    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_layer_plugin(StagePlugin(Arc::clone(&probe))).unwrap();
    let registry = builder.build();

    let mut style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:two-stage-src" } },
                "layers": [{
                    "id": "two-stage",
                    "type": "test:two-stage-layer",
                    "source": "s",
                    "source-layer": "pts",
                    "layout": { "manifest": "https://example.com/manifest.txt" }
                }]
            }"#,
        )
        .unwrap(),
    );

    let stub = Arc::new(StubFileSource::new(ResponseType::Manual));
    stub.set_response(crate::storage::Kind::Plugin, |_resource| {
        let mut response = crate::storage::Response::new();
        response.data = Some(Arc::new(b"late-badge".to_vec()));
        Some(response)
    });
    let file_source: Arc<dyn crate::storage::FileSource> = Arc::<StubFileSource>::clone(&stub);
    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    transform.jump_to(&CameraOptions::default());

    let mut missing_images = Vec::new();
    for _ in 0..8 {
        let params = UpdateParameters {
            fade_duration: Some(Duration::ZERO),
            file_source: Some(Arc::clone(&file_source)),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Static)
        };
        let (_, events) = renderer.try_frame(&Arc::new(params));
        for event in events {
            if let RendererEvent::StyleImageMissing(id) = event {
                missing_images.push(id);
            }
        }
        stub.respond_to_all();
        pool.run_all();
        if !missing_images.is_empty() {
            break;
        }
    }
    assert_eq!(
        missing_images,
        vec!["late-badge".to_owned()],
        "build-phase depend_on_image after layout-resource resolution must emit StyleImageMissing"
    );

    // Supply the missing style image; the waiting tile must resolve both the
    // cached layout resource and the newly added image and settle cleanly.
    let badge_px = [12u8, 34, 56, 255];
    let mut pixels = mln_style::bitmap::PremultipliedImage::new(Size::new(1, 1));
    pixels.data.copy_from_slice(&badge_px);
    let image = Arc::new(
        mln_style::image::StyleImage::new(
            "late-badge".to_owned(),
            pixels,
            1.0,
            false,
            Vec::new(),
            Vec::new(),
            None,
            None,
            None,
        )
        .unwrap(),
    );
    let mut next_style = (*style).clone();
    next_style.apply(mln_style::Edit::AddImage(image)).unwrap();
    style = Arc::new(next_style);

    assert_eq!(render_until_settled(&mut renderer, &pool, &style, &transform, &file_source), RenderMode::Full);
    assert_eq!(probe.lock().seen_names.last(), Some(&Some("late-badge".to_owned())));
    assert_eq!(probe.lock().prepared_images.last(), Some(&Some(badge_px.to_vec())));
}

#[test]
fn hit_cx_evaluates_global_state_layout_property() {
    struct GlobalStateHitPlugin(Arc<Mutex<Option<f32>>>);
    struct GlobalStateHitInstance(Arc<Mutex<Option<f32>>>);

    const HIT_PROPS: &[mln_plugin::PropertyDesc<'static>] =
        &[mln_plugin::PropertyDesc::layout("hit-size", mln_plugin::PropertyDefault::Float(1.0))];

    impl mln_plugin::LayerPlugin for GlobalStateHitPlugin {
        type Instance = GlobalStateHitInstance;

        fn desc(&self) -> mln_plugin::LayerDesc<'_> {
            mln_plugin::LayerDesc {
                name: "test:global-state-hit-layer",
                input: mln_plugin::LayerInput::GeometryTiles,
                properties: HIT_PROPS,
                ..mln_plugin::LayerDesc::default()
            }
        }

        fn create_instance(&self, _evaluated: mln_plugin::EvaluatedLayer<'_>) -> mln_plugin::Result<Self::Instance> {
            Ok(GlobalStateHitInstance(Arc::clone(&self.0)))
        }

        fn build_tile_geometry(
            &self,
            cx: &mut mln_plugin::TileBuildCx<'_>,
            out: &mut mln_plugin::TileGeometryBuilder<'_>,
        ) -> mln_plugin::Result<()> {
            for i in 0..cx.feature_count() {
                cx.load_feature(i)?;
                cx.index_current_feature()?;
            }
            out.set_metadata(b"hit")?;
            Ok(())
        }
    }

    impl mln_plugin::LayerInstance for GlobalStateHitInstance {
        type TileResources = ();

        fn evaluate(&mut self, _cx: mln_plugin::EvaluateCx<'_>) -> mln_plugin::Evaluation {
            mln_plugin::Evaluation::passes(mln_plugin::RenderPasses::TRANSLUCENT)
        }

        fn prepare(&mut self, _cx: &mut mln_plugin::PrepareCx<'_, ()>, _out: &mut mln_plugin::Draws<'_>) {}

        fn hit(&self, cx: mln_plugin::HitCx<'_>) -> mln_plugin::Hit {
            *self.0.lock() = cx.eval_layout_f32(0).ok();
            mln_plugin::Hit::InPlace
        }
    }

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:gs-hit-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let seen = Arc::new(Mutex::new(None));
    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_layer_plugin(GlobalStateHitPlugin(Arc::clone(&seen))).unwrap();
    let registry = builder.build();

    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "state": { "hitSize": { "default": 17.5 } },
                "sources": { "s": { "type": "test:gs-hit-src" } },
                "layers": [{
                    "id": "gs-hit",
                    "type": "test:global-state-hit-layer",
                    "source": "s",
                    "source-layer": "pts",
                    "layout": { "hit-size": ["global-state", "hitSize"] }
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

    for _ in 0..4 {
        let params = UpdateParameters {
            fade_duration: Some(Duration::ZERO),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
        };
        renderer.frame(&Arc::new(params));
        pool.run_all();
    }

    let query = crate::query::RenderedQueryOptions { layer_ids: Some(vec!["gs-hit".to_owned()]), filter: None };
    let hits = renderer
        .renderer
        .query_rendered_features(
            &[crate::geo::ScreenCoordinate::new(0.0, 0.0), crate::geo::ScreenCoordinate::new(64.0, 64.0)],
            &query,
        )
        .unwrap();
    assert_eq!(hits.len(), 1, "expected feature hit from plugin layer");
    assert_eq!(*seen.lock(), Some(17.5), "EngineHitCx::eval_layout_f32 must evaluate global-state expressions");
}

#[test]
fn hit_cx_evaluates_layout_at_tile_zoom_and_paint_at_camera_zoom() {
    #[derive(Default)]
    struct ZoomHitProbe {
        layout_size: Option<f32>,
        paint_size: Option<f32>,
    }

    struct ZoomHitPlugin(Arc<Mutex<ZoomHitProbe>>);
    struct ZoomHitInstance(Arc<Mutex<ZoomHitProbe>>);

    const ZOOM_HIT_PROPS: &[mln_plugin::PropertyDesc<'static>] = &[
        mln_plugin::PropertyDesc::layout("l-size", mln_plugin::PropertyDefault::Float(1.0)),
        mln_plugin::PropertyDesc::paint("p-size", mln_plugin::PropertyDefault::Float(1.0)),
    ];

    impl mln_plugin::LayerPlugin for ZoomHitPlugin {
        type Instance = ZoomHitInstance;

        fn desc(&self) -> mln_plugin::LayerDesc<'_> {
            mln_plugin::LayerDesc {
                name: "test:zoom-hit-layer",
                input: mln_plugin::LayerInput::GeometryTiles,
                properties: ZOOM_HIT_PROPS,
                ..mln_plugin::LayerDesc::default()
            }
        }

        fn create_instance(&self, _evaluated: mln_plugin::EvaluatedLayer<'_>) -> mln_plugin::Result<Self::Instance> {
            Ok(ZoomHitInstance(Arc::clone(&self.0)))
        }

        fn build_tile_geometry(
            &self,
            cx: &mut mln_plugin::TileBuildCx<'_>,
            out: &mut mln_plugin::TileGeometryBuilder<'_>,
        ) -> mln_plugin::Result<()> {
            for i in 0..cx.feature_count() {
                cx.load_feature(i)?;
                cx.index_current_feature()?;
            }
            out.set_metadata(b"hit")?;
            Ok(())
        }
    }

    impl mln_plugin::LayerInstance for ZoomHitInstance {
        type TileResources = ();

        fn evaluate(&mut self, _cx: mln_plugin::EvaluateCx<'_>) -> mln_plugin::Evaluation {
            mln_plugin::Evaluation::passes(mln_plugin::RenderPasses::TRANSLUCENT)
        }

        fn prepare(&mut self, _cx: &mut mln_plugin::PrepareCx<'_, ()>, _out: &mut mln_plugin::Draws<'_>) {}

        fn hit(&self, cx: mln_plugin::HitCx<'_>) -> mln_plugin::Hit {
            let mut probe = self.0.lock();
            probe.layout_size = cx.eval_layout_f32(0).ok();
            probe.paint_size = cx.eval_paint_f32(0).ok();
            mln_plugin::Hit::InPlace
        }
    }

    let style_src = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: "test:zoom-hit-src", layer_kind: SourceKind::Geometry, from_json: true },
        None,
    )
    .unwrap();
    let engine_src = DynamicSourceType::leak(
        style_src,
        Arc::new(StubSourceHandler { probe: Arc::new(Mutex::new(SourceProbe::default())) }),
    )
    .unwrap();

    let probe = Arc::new(Mutex::new(ZoomHitProbe::default()));
    let mut builder = RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_dynamic_source_type(engine_src).unwrap();
    builder.add_layer_plugin(ZoomHitPlugin(Arc::clone(&probe))).unwrap();
    let registry = builder.build();

    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": { "s": { "type": "test:zoom-hit-src" } },
                "layers": [{
                    "id": "zoom-hit",
                    "type": "test:zoom-hit-layer",
                    "source": "s",
                    "source-layer": "pts",
                    "layout": { "l-size": ["interpolate", ["linear"], ["zoom"], 0, 10, 1, 20] },
                    "paint": { "p-size": ["interpolate", ["linear"], ["zoom"], 0, 10, 1, 20] }
                }]
            }"#,
        )
        .unwrap(),
    );

    let pool = crate::exec::pool::Pool::local();
    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), Arc::clone(&registry), &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    // Camera at fractional zoom 0.5 renders overscaled_z = 0 tiles.
    transform.jump_to(&CameraOptions { zoom: Some(0.5), ..CameraOptions::default() });

    for _ in 0..4 {
        let params = UpdateParameters {
            fade_duration: Some(Duration::ZERO),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
        };
        renderer.frame(&Arc::new(params));
        pool.run_all();
    }

    let query = crate::query::RenderedQueryOptions { layer_ids: Some(vec!["zoom-hit".to_owned()]), filter: None };
    let hits = renderer
        .renderer
        .query_rendered_features(
            &[crate::geo::ScreenCoordinate::new(0.0, 0.0), crate::geo::ScreenCoordinate::new(64.0, 64.0)],
            &query,
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    let p = probe.lock();
    assert_eq!(p.layout_size, Some(10.0), "layout property in hit() must evaluate at tile overscaled_z (0)");
    assert_eq!(p.paint_size, Some(15.0), "paint property in hit() must evaluate at camera zoom (0.5)");
}
