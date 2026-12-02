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
