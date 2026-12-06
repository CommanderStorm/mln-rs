//! Plugin ABI hot paths: expression evaluation, projection coordinate batches,
//! geometry-tile layout, and per-frame drawing, each measured both in-process
//! (`mln_engine::RegistryBuilder`) and across the memory-isolated C Plugin ABI
//! (`mln_plugin_c` -> `libmaplibre_native_c`).

use std::borrow::Cow;
use std::hint::black_box;
use std::sync::Arc;

use mln_bench_workload::paths::{VIEW, tile_center};
use mln_engine::Registry;
use mln_engine::bench::TileLayout;
use mln_engine::camera::CameraOptions;
use mln_engine::map::MapMode;
use mln_engine::tile::TileData;
use mln_location_puck::LocationPuckPlugin;
use mln_ngon::NgonPlugin;
use mln_projections::{EPSG_3413_NAME, Epsg3413Plugin};
use mln_regex::RegexMatchPlugin;
use mln_style::Style;
use mln_style::conversion::Convertible;
use mln_style::crs::CrsLatLng;
use mln_style::error::Error;
use mln_style::expression::{EvaluationContext, ParsingContext};
use mln_style::feature::{FeatureType, GeometryCollection, GeometryTileFeature, Identifier, PropertyMap, ValueRef};
use mln_style::geo::LatLng;
use serde_json::{Value, json};

use super::{DENSE, asset_path, tile_bytes, tile_data};
use crate::scenario::{Bench, Kind, Scenario};
use crate::support::fixtures::{Fixtures, Tiles};
use crate::support::map::HeadlessMap;

pub(crate) const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "micro/plugin/expression/in-process",
        kind: Kind::Micro,
        question: "What does evaluating a plugin expression function over a dense tile's features cost in-process?",
        run: expression_in_process,
    },
    Scenario {
        name: "micro/plugin/expression/c-abi",
        kind: Kind::Micro,
        question: "What does evaluating a plugin expression function over a dense tile's features cost across the C Plugin ABI?",
        run: expression_c_abi,
    },
    Scenario {
        name: "micro/plugin/projection/in-process",
        kind: Kind::Micro,
        question: "What does converting a batch of coordinates through a plugin projection cost in-process?",
        run: projection_in_process,
    },
    Scenario {
        name: "micro/plugin/projection/c-abi",
        kind: Kind::Micro,
        question: "What does converting a batch of coordinates through a plugin projection cost across the C Plugin ABI?",
        run: projection_c_abi,
    },
    Scenario {
        name: "micro/plugin/layout/in-process",
        kind: Kind::Micro,
        question: "What does laying out a dense tile's points in a plugin layer cost in-process?",
        run: layout_in_process,
    },
    Scenario {
        name: "micro/plugin/layout/c-abi",
        kind: Kind::Micro,
        question: "What does laying out a dense tile's points in a plugin layer cost across the C Plugin ABI?",
        run: layout_c_abi,
    },
    Scenario {
        name: "micro/plugin/draw/in-process",
        kind: Kind::Micro,
        question: "What does drawing tiled and frame plugin layers over a city cost in-process?",
        run: draw_in_process,
    },
    Scenario {
        name: "micro/plugin/draw/c-abi",
        kind: Kind::Micro,
        question: "What does drawing tiled and frame plugin layers over a city cost across the C Plugin ABI?",
        run: draw_c_abi,
    },
];

/// Keeps the C registry's callback keep-alive guard live for the duration of
/// a `c-abi` scenario.
enum PluginRegistry {
    InProcess(Arc<Registry>),
    CAbi(maplibre_native_c::ExtractedRegistry),
}

impl PluginRegistry {
    fn registry(&self) -> Arc<Registry> {
        match self {
            Self::InProcess(reg) => Arc::clone(reg),
            Self::CAbi(extracted) => extracted.registry(),
        }
    }
}

fn build_in_process_registry() -> PluginRegistry {
    let mut builder = mln_engine::RegistryBuilder::new();
    mln_builtins::register_builtins(&mut builder).expect("built-ins register");
    builder.add_expression_plugin(RegexMatchPlugin::new()).expect("regex expression registers");
    builder.add_projection_plugin(Epsg3413Plugin::new()).expect("EPSG:3413 registers");
    builder.add_layer_plugin(NgonPlugin::new()).expect("ngon registers");
    builder.add_layer_plugin(LocationPuckPlugin::new()).expect("location-puck registers");
    PluginRegistry::InProcess(builder.build())
}

#[expect(unsafe_code, reason = "loads first-party plugins through the public C registry API")]
fn build_c_abi_registry() -> PluginRegistry {
    use core::ffi::c_void;

    use mln_plugin_abi::raw::{BufferView, Diagnostic, PluginEntryFn, STATUS_OK, Status};
    use mln_plugin_c::PluginRegistrar;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct LibraryPathModule {
        path: BufferView,
        symbol: BufferView,
        config: BufferView,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EntryPointModule {
        entry: PluginEntryFn,
        user_data: *mut c_void,
        config: BufferView,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WebModule {
        module: u32,
        config: BufferView,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union ModuleData {
        library_path: LibraryPathModule,
        entry_point: EntryPointModule,
        web_module: WebModule,
    }

    #[repr(C)]
    struct PluginModule {
        size: u32,
        kind: u32,
        data: ModuleData,
    }

    const MODULE_KIND_ENTRY_POINT: u32 = 2;

    unsafe extern "C" {
        fn mln_registry_builder_create(out_builder: *mut u64, out_diagnostic: *mut Diagnostic) -> Status;
        fn mln_registry_builder_release(builder: u64);
        fn mln_registry_builder_register_builtins(builder: u64, out_diagnostic: *mut Diagnostic) -> Status;
        fn mln_registry_builder_load_plugin(
            builder: u64,
            plugin: *const PluginModule,
            out_diagnostic: *mut Diagnostic,
        ) -> Status;
        fn mln_registry_builder_build(builder: u64, out_registry: *mut u64, out_diagnostic: *mut Diagnostic) -> Status;
        fn mln_registry_release(registry: u64);
    }

    fn register_all(reg: &mut PluginRegistrar<'_>) -> mln_plugin::Result<()> {
        reg.register_expression(RegexMatchPlugin::new())?;
        reg.register_projection(Epsg3413Plugin::new())?;
        reg.register_layer(NgonPlugin::new())?;
        reg.register_layer(LocationPuckPlugin::new())?;
        Ok(())
    }

    unsafe extern "C" fn entry(
        host: *const mln_plugin_abi::raw::PluginHost,
        user_data: *mut c_void,
        config: BufferView,
        out_diagnostic: *mut Diagnostic,
    ) -> Status {
        // SAFETY: host upholds `mln_plugin_entry_fn` contract.
        unsafe { mln_plugin_c::__private::run_native_entry(host, user_data, config, out_diagnostic, register_all) }
    }

    let mut diag = Diagnostic::new();
    let mut builder = 0u64;
    // SAFETY: `builder` starts at 0 and `diag` is valid for writes.
    assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, &raw mut diag) }, STATUS_OK);
    // SAFETY: `builder` is live.
    assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, &raw mut diag) }, STATUS_OK);

    let module = PluginModule {
        size: size_of::<PluginModule>() as u32,
        kind: MODULE_KIND_ENTRY_POINT,
        data: ModuleData {
            entry_point: EntryPointModule {
                entry: Some(entry),
                user_data: core::ptr::null_mut(),
                config: BufferView::from_slice(&[]),
            },
        },
    };
    // SAFETY: `builder`, `module`, and `diag` are valid for the call.
    assert_eq!(unsafe { mln_registry_builder_load_plugin(builder, &raw const module, &raw mut diag) }, STATUS_OK);

    let mut reg_handle = 0u64;
    // SAFETY: `builder` is live and `reg_handle` starts at 0.
    assert_eq!(unsafe { mln_registry_builder_build(builder, &raw mut reg_handle, &raw mut diag) }, STATUS_OK);
    let extracted = maplibre_native_c::extract_registry(reg_handle).expect("extract C registry");
    // SAFETY: `builder` and `reg_handle` are live; `extracted` retains the `Arc<RegistryEntry>`.
    unsafe {
        mln_registry_builder_release(builder);
        mln_registry_release(reg_handle);
    }
    PluginRegistry::CAbi(extracted)
}

// ---------------------------------------------------------------------------
// 1. Expression evaluation
// ---------------------------------------------------------------------------

const EXPR_ROUNDS: u64 = 16;

fn expression_in_process(bench: &mut Bench) {
    run_expression(bench, &build_in_process_registry());
}

fn expression_c_abi(bench: &mut Bench) {
    run_expression(bench, &build_c_abi_registry());
}

/// Evaluates `org.maplibre.regex-match` over every `poi` and
/// `transportation_name` feature in the densest street tile ([`DENSE`]).
fn run_expression(bench: &mut Bench, plugin_reg: &PluginRegistry) {
    let fixtures = Fixtures::open(bench);
    let reg = plugin_reg.registry();
    let data = tile_data(Tiles::Street, &tile_bytes(&fixtures, Tiles::Street, DENSE.id));
    let mut features = decoded(&data, "poi");
    features.extend(decoded(&data, "transportation_name"));
    assert!(!features.is_empty(), "dense tile has poi/transportation_name features");

    let expr_json =
        json!(["org.maplibre.regex-match", ["coalesce", ["get", "name"], ""], "^[A-Z][a-z]+\\s+(St|Ave|Blvd)$"]);
    let mut parser = ParsingContext::new(reg.style().functions());
    let expr = parser.parse_expression(&Convertible::from(&expr_json), None).expect("regex-match expression parses");

    let zoom = f64::from(DENSE.id.0);
    for _ in 0..EXPR_ROUNDS {
        bench.measure(|| {
            for feature in &features {
                let cx = EvaluationContext::with_zoom_feature(zoom, Some(feature));
                let _ = black_box(expr.evaluate_typed(&cx));
            }
        });
    }
    bench.per("evaluation", EXPR_ROUNDS * features.len() as u64);
}

// ---------------------------------------------------------------------------
// 2. Projection coordinate batches
// ---------------------------------------------------------------------------

const PROJ_BATCH_SIZE: usize = 1024;
const PROJ_ROUNDS: u64 = 4;

fn projection_in_process(bench: &mut Bench) {
    run_projection(bench, &build_in_process_registry());
}

fn projection_c_abi(bench: &mut Bench) {
    run_projection(bench, &build_c_abi_registry());
}

/// Runs forward + inverse batch conversion through `EPSG:3413` over all
/// vertices of the Natural Earth countries GeoJSON fixture, chunked into
/// 1,024-coordinate batches.
fn run_projection(bench: &mut Bench, plugin_reg: &PluginRegistry) {
    let fixtures = Fixtures::open(bench);
    let reg = plugin_reg.registry();
    let mapping = reg.style().projection(EPSG_3413_NAME).expect("EPSG:3413 registered");

    let raw = fixtures.read("geojson/ne_10m_admin_0_countries.geojson");
    let value: Value = serde_json::from_slice(&raw).expect("countries GeoJSON parses");
    let mut coords = Vec::new();
    collect_geojson_coords(&value, &mut coords);
    assert!(!coords.is_empty(), "countries GeoJSON has coordinates");

    let mut world = vec![[0.0f64; 2]; PROJ_BATCH_SIZE];
    let mut back = vec![CrsLatLng::INVALID; PROJ_BATCH_SIZE];

    for _ in 0..PROJ_ROUNDS {
        bench.measure(|| {
            for chunk in coords.chunks(PROJ_BATCH_SIZE) {
                let n = chunk.len();
                mapping.world_from_lat_lngs(chunk, &mut world[..n]);
                mapping.lat_lngs_from_world(&world[..n], &mut back[..n]);
                black_box(&back[..n]);
            }
        });
    }
    bench.per("coordinate", PROJ_ROUNDS * coords.len() as u64);
}

fn collect_geojson_coords(value: &Value, out: &mut Vec<CrsLatLng>) {
    match value {
        Value::Array(items) => {
            if items.len() >= 2
                && let (Some(lon), Some(lat)) = (items[0].as_f64(), items[1].as_f64())
            {
                // Clamp into EPSG:3413's northern-hemisphere domain so every
                // point exercises both forward and inverse trig paths.
                out.push(CrsLatLng::new(lat.abs().clamp(45.0, 89.5), lon.clamp(-180.0, 180.0)));
                return;
            }
            for item in items {
                collect_geojson_coords(item, out);
            }
        }
        Value::Object(map) => {
            for val in map.values() {
                collect_geojson_coords(val, out);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 3. Geometry-tile plugin layout
// ---------------------------------------------------------------------------

fn layout_in_process(bench: &mut Bench) {
    run_layout(bench, &build_in_process_registry());
}

fn layout_c_abi(bench: &mut Bench) {
    run_layout(bench, &build_c_abi_registry());
}

fn ngon_poi_layer() -> Value {
    json!({
        "id": "poi-ngon",
        "type": mln_ngon::LAYER_TYPE,
        "source": "openmaptiles",
        "source-layer": "poi",
        "paint": {
            "ngon-corners": ["match", ["get", "class"], "restaurant", 6, "cafe", 5, 4],
            "ngon-radius": ["interpolate", ["linear"], ["coalesce", ["get", "rank"], 10], 1, 10, 50, 4],
            "ngon-color": ["match", ["get", "class"], "restaurant", "#e6550d", "cafe", "#3182bd", "#31a354"],
            "ngon-stroke-width": 1.5,
            "ngon-stroke-color": "#ffffff"
        }
    })
}

/// Lays out the dense street tile's `poi` features using `org.maplibre.ngon`.
fn run_layout(bench: &mut Bench, plugin_reg: &PluginRegistry) {
    let fixtures = Fixtures::open(bench);
    let reg = plugin_reg.registry();
    let mut style_json = fixtures.style_value(Tiles::Street);
    style_json["layers"] = json!([ngon_poi_layer()]);
    let style = Style::from_json(reg.style(), &style_json.to_string()).expect("ngon style parses");

    let bytes = tile_bytes(&fixtures, Tiles::Street, DENSE.id);
    let load = |url: &str| Some(fixtures.read(&asset_path(url)));
    let job = TileLayout::overscaled(
        &reg,
        &style,
        "openmaptiles",
        |layer_type| layer_type == mln_ngon::LAYER_TYPE,
        DENSE.id,
        DENSE.id.0,
        &tile_data(Tiles::Street, &bytes),
        load,
    )
    .expect("ngon tile layout job builds");

    for _ in 0..DENSE.repeats {
        let laid = bench.measure(|| job.run(tile_data(Tiles::Street, &bytes)).expect("ngon tile lays out"));
        drop(black_box(laid));
    }
    bench.per("tile", DENSE.repeats);
}

// ---------------------------------------------------------------------------
// 4. Plugin layer frame drawing
// ---------------------------------------------------------------------------

const DRAW_FRAMES: usize = 30;

fn draw_in_process(bench: &mut Bench) {
    run_draw(bench, &build_in_process_registry());
}

fn draw_c_abi(bench: &mut Bench) {
    run_draw(bench, &build_c_abi_registry());
}

/// Draws `org.maplibre.ngon` (tiled geometry plugin) and
/// `org.maplibre.location-puck` (frame plugin) over San Francisco's densest
/// tile at zoom 14 for [`DRAW_FRAMES`] settled frames.
fn run_draw(bench: &mut Bench, plugin_reg: &PluginRegistry) {
    let fixtures = Fixtures::open(bench);
    let center = tile_center(14, 2621, 6332);
    let mut style_json = fixtures.style_value(Tiles::Street);
    style_json["layers"] = json!([
        ngon_poi_layer(),
        {
            "id": "puck",
            "type": mln_location_puck::LAYER_TYPE,
            "paint": {
                "puck-position": [center.longitude(), center.latitude()],
                "puck-bearing": 35,
                "puck-bearing-visible": true,
                "puck-accuracy-radius": 80
            }
        }
    ]);
    let camera = CameraOptions {
        center: Some(LatLng::new(center.latitude(), center.longitude()).expect("valid center")),
        zoom: Some(14.0),
        pitch: Some(0.0),
        bearing: Some(0.0),
        ..Default::default()
    };

    let mut map = HeadlessMap::open_with_registry(
        bench,
        &fixtures,
        VIEW,
        MapMode::Continuous,
        &style_json.to_string(),
        &camera,
        plugin_reg.registry(),
    );
    map.settle();
    let work = map.background_work();
    let pipeline = map.pipeline_statistics();
    for _ in 0..DRAW_FRAMES {
        bench.measure(|| {
            map.draw_frame();
            map.wait_for_workers();
        });
    }
    bench.per_part("frame");
    bench.count("background_work", map.background_work() - work);
    map.count_pipeline(bench, pipeline);
    bench.bytes("gpu_buffers", map.gpu_buffer_bytes());
    if let Some(path) = &bench.image {
        map.save_image(path);
    }
}

// ---------------------------------------------------------------------------
// Decoded tile feature helper
// ---------------------------------------------------------------------------

fn decoded(data: &TileData, source_layer: &str) -> Vec<Decoded> {
    let Some(layer) = data.layer(source_layer).expect("a tile that decodes") else {
        return Vec::new();
    };
    (0..layer.len())
        .map(|index| {
            let feature = layer.feature(index).expect("a feature that decodes");
            Decoded {
                kind: feature.feature_type(),
                properties: feature.properties().into_owned(),
                id: feature.id(),
                geometry: feature.geometry().expect("a geometry that decodes").into_owned(),
            }
        })
        .collect()
}

struct Decoded {
    kind: FeatureType,
    properties: PropertyMap,
    id: Identifier,
    geometry: GeometryCollection,
}

impl GeometryTileFeature for Decoded {
    fn feature_type(&self) -> FeatureType {
        self.kind
    }

    fn value_ref(&self, key: &str) -> Option<ValueRef<'_>> {
        self.properties.get(key).map(ValueRef::from)
    }

    fn properties(&self) -> Cow<'_, PropertyMap> {
        Cow::Borrowed(&self.properties)
    }

    fn id(&self) -> Identifier {
        self.id.clone()
    }

    fn geometries(&self) -> Result<Cow<'_, GeometryCollection>, Error> {
        Ok(Cow::Borrowed(&self.geometry))
    }
}
