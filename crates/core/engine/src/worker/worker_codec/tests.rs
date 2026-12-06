// The worker codec on a real tile: a job behind the codec gives the same
// layout as one run directly, and it crosses without loss.

use std::sync::Arc;

use mln_style::bitmap::PremultipliedImage;
use mln_style::collections::VecSet;
use mln_style::conversion::{Convertible, Error as ConversionError};
use mln_style::crs::WorldMapping;
use mln_style::layer::{Layer, convert_layer};
use mln_style::layers::Fill;
use mln_style::property::evaluation::PropertyEvaluationParameters;
use mln_style::property::transition::{TransitionOptions, TransitionParameters};
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;
use mln_wire::payload::Payload;

use super::map_side::MapCodec;
use super::worker_side::WorkerCodec;
use super::{Encoded, TileWorkerHost, envelope, fields};
use crate::draw::dynamic_texture_atlas::DynamicTextureAtlas;
use crate::image::image_store::{ImageMap, ImageType};
use crate::layer::layer_type::{ErasedEvaluatedLayer, EvaluatedLayer};
use crate::layer::tile_layout::{Dependencies, LayoutParams, Resolved};
use crate::map::MapMode;
use crate::text::glyph::{GlyphFont, GlyphMap, GlyphRange};
use crate::text::glyph_pbf::parse_glyph_pbf;
use crate::text::glyph_store::ShapeResults;
use crate::text::tagged_string::font_stack_hash;
use crate::tile::{MltTile, MvtTile, OverscaledTileID, TileData};
use crate::tile_store::contents::LayoutResult;
use crate::worker::job::{
    DataCache, DataInput, DataKey, Job, JobId, JobResult, LayoutJob, LayoutOutput, Run, SourceKey, SourceStyle,
    TileKey, run_job,
};
use crate::worker::tile_workers::InlineWorkers;

fn fixture(path: &str) -> Vec<u8> {
    let path = std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata").join(path);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn tile_data() -> TileData {
    TileData::Mvt(MvtTile::new(Arc::new(fixture("test/fixtures/map/issue12432/0-0-0.mvt"))))
}

fn convert(json: &str) -> Layer {
    let json: serde_json::Value = serde_json::from_str(json).unwrap();
    let mut error = ConversionError::default();
    convert_layer(crate::tests::registry().style(), &Convertible::from(&json), &mut error)
        .unwrap_or_else(|| panic!("{}", error.message))
}

/// A layer from its style JSON, evaluated at `z` by its render layer, as
/// the `RenderOrchestrator` evaluates it.
fn layer(json: &str, z: f64) -> Arc<dyn ErasedEvaluatedLayer> {
    layer_of(&crate::tests::registry(), json, z)
}

/// [`layer`], of the type that `registry` registers under its type's name.
fn layer_of(registry: &crate::Registry, json: &str, z: f64) -> Arc<dyn ErasedEvaluatedLayer> {
    let style = convert(json);
    let layer_type = registry.layer_type(style.info().name).expect("a layer type of the registry");
    let mut render_layer = layer_type.create_render_layer(style.style()).expect("a layer of its type");
    render_layer.evaluate(&PropertyEvaluationParameters::new(z));
    Arc::clone(&render_layer.base().evaluated_properties)
}

fn layers(jsons: &[&str]) -> Vec<Arc<dyn ErasedEvaluatedLayer>> {
    jsons.iter().map(|json| layer(json, 0.0)).collect()
}

fn style(layers: &[Arc<dyn ErasedEvaluatedLayer>]) -> Arc<SourceStyle> {
    style_in(layers, WorldMapping::default())
}

/// [`style`], of a map drawn in `world`.
fn style_in(layers: &[Arc<dyn ErasedEvaluatedLayer>], world: WorldMapping) -> Arc<SourceStyle> {
    Arc::new(SourceStyle {
        version: 0,
        layers: layers.to_vec(),
        global_state: None,
        font_faces: None,
        glyph_pbfs: true,
        world,
        layer_groups: std::sync::OnceLock::new(),
    })
}

/// The job id of tile 0/0/0's `generation`.
fn id(generation: u64) -> JobId {
    let tile = TileKey { source: SourceKey(1), id: OverscaledTileID::new(0, 0, CanonicalTileID::new(0, 0, 0)) };
    JobId::Tile { tile, generation }
}

/// The key of `load` of tile 0/0/0's data.
fn key(load: u64) -> DataKey {
    DataKey { source: SourceKey(1), tile: CanonicalTileID::new(0, 0, 0), load }
}

/// A layout job of tile 0/0/0.
fn job(style: &Arc<SourceStyle>, data: DataInput, resolved: Resolved) -> Run {
    let job = LayoutJob {
        style: Arc::clone(style),
        available_images: Arc::new(VecSet::new()),
        data,
        params: LayoutParams {
            mode: MapMode::Static,
            pixel_ratio: 1.0,
            subdivision_granularity: SubdivisionGranularitySetting::none(),
            first_load: true,
        },
        resolved: Arc::new(resolved),
    };
    Run { id: id(1), job: Job::Layout(job), superseded: Arc::default() }
}

fn full(data: &TileData) -> DataInput {
    DataInput::Full { key: key(1), data: Some(data.clone()) }
}

/// What a tile answers `NeedsDeps` with: the glyphs of the 0-255 fixture
/// range, for any font stack, and the images of the emerald sprite, packed
/// into a fresh atlas.
fn answer(dependencies: &Dependencies) -> Resolved {
    let range = GlyphRange::new(0, 255, GlyphFont::FontPBF);
    let glyphs = parse_glyph_pbf(range, &fixture("test/fixtures/resources/glyphs.pbf")).unwrap();
    let mut glyph_map = GlyphMap::new();
    for (font_stack, ids) in &dependencies.glyphs.glyphs {
        let font_glyphs = glyph_map.entry(font_stack_hash(font_stack)).or_default();
        for id in ids {
            let glyph = glyphs.iter().find(|glyph| glyph.id == *id).cloned().map(Arc::new);
            font_glyphs.insert(*id, glyph);
        }
    }
    let sprite = crate::image::sprite::sprite_parser::parse_sprite(
        "default",
        &crate::image::decode_image(&fixture("test/fixtures/annotations/emerald.png")).unwrap(),
        &fixture("test/fixtures/annotations/emerald.json"),
    )
    .unwrap();
    let (mut icon_map, mut pattern_map) = (ImageMap::new(), ImageMap::new());
    for image in sprite {
        match dependencies.images.get(&image.id) {
            Some(ImageType::Icon) => icon_map.insert(image.id.clone(), image),
            Some(ImageType::Pattern) => pattern_map.insert(image.id.clone(), image),
            None => None,
        };
    }
    let missing_images = dependencies
        .images
        .keys()
        .filter(|id| !icon_map.contains_key(*id) && !pattern_map.contains_key(*id))
        .cloned()
        .collect();
    let mut atlas = DynamicTextureAtlas::new();
    let glyph_page = atlas.pack_glyphs(&glyph_map);
    let image_page = atlas.pack_images(&icon_map, &pattern_map);
    Resolved {
        glyphs: glyph_page.positions,
        shaping: ShapeResults::new(),
        icons: image_page.icons,
        patterns: image_page.patterns,
        missing_images,
        ..Resolved::default()
    }
}

/// Runs `run` on this thread, as `PoolWorkers` does.
fn direct_result(run: Run) -> JobResult {
    InlineWorkers::run(run).result
}

/// Runs the job of `style` and `data` until it lays out, answering its
/// `NeedsDeps` with `run`.
fn lay_out(style: &Arc<SourceStyle>, data: &TileData, mut run: impl FnMut(Run) -> JobResult) -> LayoutOutput {
    let mut resolved = Resolved::default();
    loop {
        match run(job(style, full(data), resolved)) {
            JobResult::Laid(output) => return output,
            JobResult::NeedsDeps(needs) => resolved = answer(&needs),
            JobResult::NeedsData => panic!("the job carried its data"),
            JobResult::Raster(_) | JobResult::Dem(_) | JobResult::Resource(_) => {
                panic!("a decode's result")
            }
            JobResult::Failed(error) => panic!("{error}"),
        }
    }
}

/// The two sides of the codec, with a worker's data cache: a job is encoded
/// on the map side, decoded on the worker's, and its reply back.
struct ThroughCodec {
    map: MapCodec,
    worker: WorkerCodec,
    cache: DataCache,
}

impl ThroughCodec {
    fn new() -> Self {
        Self::of(&crate::tests::registry())
    }

    /// The codec of `registry`'s types.
    fn of(registry: &Arc<crate::Registry>) -> Self {
        ThroughCodec {
            map: MapCodec::new(Arc::clone(registry)),
            worker: WorkerCodec::new(Arc::clone(registry)),
            cache: DataCache::new(1 << 20),
        }
    }

    /// The reply to `run`, encoded on the worker's side.
    fn reply(&mut self, request: Encoded) -> Encoded {
        let (id, body) = envelope::read_job_id(&request.bytes).unwrap();
        let job = self.worker.decode_job(body, request.payloads).unwrap();
        let (sender, reply) = std::sync::mpsc::channel();
        run_job(Run { id, job, superseded: Arc::default() }, Some(&mut self.cache), None, move |r, times| {
            let _ = sender.send((r, times));
        });
        let (reply, times) = reply.try_recv().expect("a reply before returning");
        self.worker.encode_reply(&reply, &times)
    }

    /// Decodes a reply on the map side.
    fn decode(&mut self, reply: Encoded) -> (JobId, JobResult) {
        let (id, _, body) = envelope::read_reply_header(&reply.bytes).unwrap();
        (id, self.map.decode_result(body, reply.payloads))
    }

    fn run(&mut self, run: &Run) -> JobResult {
        let id = run.id;
        let request = self.map.encode_run(run).unwrap();
        let reply = self.reply(request);
        let (replied, result) = self.decode(reply);
        assert_eq!(replied, id);
        result
    }
}

/// What of a layout tells it apart: the encodings of its buckets and feature
/// index without a codec's context, with every value in full.
fn comparable(result: &LayoutResult) -> [Vec<u8>; 2] {
    [fields::encode_buckets(result), result.feature_index.encode_grid()]
}

/// Lays the tile out with `layers` and `data` through the codec, then
/// directly (in that order: decoding MLT data drops its bytes, and a tile
/// sends its data before anything decodes it), checks that both layouts
/// are the same, and returns the one that crossed.
fn cross(layers: &[Arc<dyn ErasedEvaluatedLayer>], data: &TileData) -> LayoutResult {
    cross_of(&crate::tests::registry(), layers, data)
}

/// [`cross`], through the codec of `registry`'s types.
fn cross_of(
    registry: &Arc<crate::Registry>,
    layers: &[Arc<dyn ErasedEvaluatedLayer>],
    data: &TileData,
) -> LayoutResult {
    let mut codec = ThroughCodec::of(registry);
    let style = style(layers);
    let result = lay_out(&style, data, |run| codec.run(&run)).result;
    assert_eq!(result.layer_render_data.len(), layers.len());
    assert_eq!(comparable(&lay_out(&style, data, direct_result).result), comparable(&result));
    // The tile attaches its own data.
    assert!(result.feature_index.data().is_none());
    result
}

const FILL: &str = r#"{"id": "water", "type": "fill", "source": "s", "source-layer": "water",
    "paint": {"fill-color": ["case", ["has", "class"], "red", "rgba(0, 0, 255, 0.678)"], "fill-opacity": 0.5}}"#;
const LEGACY_FILL: &str = r#"{"id": "water-legacy", "type": "fill", "source": "s", "source-layer": "water",
    "paint": {"fill-color": {"property": "class", "type": "categorical", "stops": [["ocean", "red"]]}}}"#;
const LINE: &str = r#"{"id": "coast", "type": "line", "source": "s", "source-layer": "water",
    "layout": {"line-join": "round"},
    "paint": {"line-width": ["interpolate", ["linear"], ["zoom"], 0, ["get", "w"], 4, 2], "line-color": "red"}}"#;
const LABELS: &str = r#"{"id": "labels", "type": "symbol", "source": "s", "source-layer": "admin",
    "layout": {"symbol-placement": "line", "text-field": ["to-string", ["get", "admin_level"]],
        "text-font": ["Open Sans Regular"], "text-size": ["interpolate", ["linear"], ["zoom"], 0, 10, 10, 20],
        "icon-image": "interstate_1", "icon-allow-overlap": true, "text-allow-overlap": true},
    "paint": {"text-color": ["case", ["==", ["get", "maritime"], 1], "blue", "black"]}}"#;
const LABELS_HALO: &str = r#"{"id": "labels-halo", "type": "symbol", "source": "s", "source-layer": "admin",
    "layout": {"symbol-placement": "line", "text-field": ["to-string", ["get", "admin_level"]],
        "text-font": ["Open Sans Regular"], "text-size": ["interpolate", ["linear"], ["zoom"], 0, 10, 10, 20],
        "icon-image": "interstate_1", "icon-allow-overlap": true, "text-allow-overlap": true},
    "paint": {"text-halo-color": ["case", ["==", ["get", "disputed"], 1], "red", "white"], "text-halo-width": 1}}"#;
const CIRCLE: &str = r#"{"id": "circles", "type": "circle", "source": "s", "source-layer": "admin",
    "paint": {"circle-radius": ["interpolate", ["linear"], ["zoom"], 0, ["get", "admin_level"], 10, 4],
        "circle-color": ["case", ["==", ["get", "maritime"], 1], "blue", "red"], "circle-stroke-width": 1}}"#;
const HEATMAP: &str = r#"{"id": "heat", "type": "heatmap", "source": "s", "source-layer": "admin",
    "paint": {"heatmap-weight": ["get", "admin_level"], "heatmap-radius": 10}}"#;
const EXTRUSION: &str = r#"{"id": "extrusion", "type": "fill-extrusion", "source": "s", "source-layer": "water",
    "paint": {"fill-extrusion-height": ["case", ["has", "class"], 10, 20], "fill-extrusion-color": "red"}}"#;
/// The pattern variants: a constant pattern, a zoom function of patterns
/// (a legacy function, whose literal images must stay runtime constant)
/// and a data-driven one, which has the cross-faded binders' vertices. They
/// all use one image: the atlas packs a layout's images in the order of a
/// `HashMap`, which differs between two workers, so with two images their
/// positions (and the binders' vertices) could differ between the worker
/// behind the codec and the one reached directly.
const FILL_PATTERN: &str = r#"{"id": "fill-pattern", "type": "fill", "source": "s", "source-layer": "water",
    "paint": {"fill-pattern": "grass_pattern"}}"#;
const LINE_PATTERN: &str = r#"{"id": "line-pattern", "type": "line", "source": "s", "source-layer": "admin",
    "paint": {"line-width": 4, "line-pattern": {"stops": [[0, "grass_pattern"]], "type": "interval"}}}"#;
const EXTRUSION_PATTERN: &str = r#"{"id": "extrusion-pattern", "type": "fill-extrusion", "source": "s",
    "source-layer": "water", "paint": {"fill-extrusion-height": 10,
        "fill-extrusion-pattern": ["coalesce", ["get", "pattern"], "grass_pattern"]}}"#;

/// A job behind the codec lays the tile out as one run directly, for a layer
/// of every type that takes geometry tiles (each type of the style
/// specification whose layers do must have a layer here, and its buckets a
/// wire form), and the layout comes back with the map side's own layer
/// properties.
#[test]
fn every_geometry_layer_type_crosses() {
    // The layer types of the style specification (v8.json).
    let types = [
        "fill",
        "line",
        "symbol",
        "circle",
        "heatmap",
        "fill-extrusion",
        "raster",
        "hillshade",
        "color-relief",
        "background",
    ];
    let layers_of_type = [
        ("fill", vec![FILL, LEGACY_FILL]),
        ("line", vec![LINE]),
        ("symbol", vec![LABELS]),
        ("circle", vec![CIRCLE]),
        ("heatmap", vec![HEATMAP]),
        ("fill-extrusion", vec![EXTRUSION]),
    ];
    for kind in types {
        let layer = convert(&format!(r#"{{"id": "l", "type": "{kind}", "source": "s", "source-layer": "sl"}}"#));
        let takes_geometry_tiles = layer.info().source == mln_style::layer::SourceKind::Geometry;
        assert_eq!(
            takes_geometry_tiles,
            layers_of_type.iter().any(|(t, _)| *t == kind),
            "{kind} layers need a test layer here, and their buckets a wire form"
        );
    }

    let layers: Vec<_> = layers_of_type.iter().flat_map(|(_, jsons)| jsons).map(|json| layer(json, 0.0)).collect();
    let result = cross(&layers, &tile_data());
    for (layer_id, render_data) in result.layer_render_data.iter() {
        let sent = layers.iter().find(|layer| &layer.style().base().id == layer_id).unwrap();
        assert!(std::ptr::addr_eq(render_data.layer, &raw const **sent));
        // A bucket read from a worker is new to the side that reads it.
        assert!(render_data.bucket.needs_upload());
    }
}

/// Symbol layers cross too: the first job answers what it needs, the
/// second carries the positions it resolved to, and the symbol buckets come
/// back.
#[test]
fn symbol_layouts_cross_with_their_glyphs_and_images() {
    let mut codec = ThroughCodec::new();
    let style = style(&layers(&[LABELS, LABELS_HALO]));
    let data = tile_data();
    let JobResult::NeedsDeps(needs) = codec.run(&job(&style, full(&data), Resolved::default())) else {
        panic!("expected the dependencies");
    };
    assert!(!needs.glyphs.glyphs.is_empty());
    assert_eq!(needs.images.keys().collect::<Vec<_>>(), ["interstate_1"]);

    let resolved = answer(&needs);
    assert!(!resolved.glyphs.is_empty() && resolved.icons.contains_key("interstate_1"));
    let JobResult::Laid(output) = codec.run(&job(&style, DataInput::Cached(key(1)), resolved)) else {
        panic!("expected the layout");
    };
    assert_eq!(output.deps.images.keys().collect::<Vec<_>>(), ["interstate_1"]);
    assert_eq!(output.result.layer_render_data.len(), 2);
}

/// A text color in a format section overrides the paint property, which
/// the symbol layer turns into a `FormatSectionOverride` expression when it
/// transitions: it crosses with the layer's properties and back with the
/// binders.
#[test]
fn format_section_overrides_cross() {
    let layer = convert(
        r#"{"id": "formatted", "type": "symbol", "source": "s", "source-layer": "admin",
        "layout": {"symbol-placement": "line", "text-font": ["Open Sans Regular"], "text-allow-overlap": true,
            "text-field": ["format", ["to-string", ["get", "admin_level"]], {"text-color": "red"}]},
        "paint": {"text-color": "blue"}}"#,
    );
    let mut render_layer = crate::tests::render_layer(layer.style());
    render_layer.transition(&TransitionParameters::new(None, TransitionOptions::default()));
    render_layer.evaluate(&PropertyEvaluationParameters::new(0.0));
    let layers = vec![Arc::clone(&render_layer.base().evaluated_properties)];
    cross(&layers, &tile_data());
}

/// MLT tile data crosses as its bytes too.
#[test]
fn mlt_tiles_cross() {
    let data = TileData::Mlt(MltTile::new(Arc::new(fixture("test/fixtures/map/issue12432/0-0-0.mlt"))));
    cross(&layers(&[FILL, LINE]), &data);
}

/// Pattern layers cross with their images: the worker's image request
/// reaches the tile, and the layout comes back as a job run directly makes
/// it.
#[test]
fn pattern_layouts_cross() {
    cross(&layers(&[FILL_PATTERN, LINE_PATTERN, EXTRUSION_PATTERN]), &tile_data());
}

/// GeoJSON tiles cross as their features: each geometry type, properties
/// and identifiers come out as they went in, and the layout is the one a
/// job run directly makes.
#[test]
fn geojson_tiles_cross() {
    use geo_types::{
        Coord, Geometry, GeometryCollection, LineString, MultiLineString, MultiPoint, MultiPolygon, Polygon,
    };
    use mln_style::feature::{Feature, Identifier, PropertyMap};

    let p = |x: i16, y: i16| Coord { x, y };
    let line = |coords: Vec<Coord<i16>>| LineString(coords);
    let square =
        |x: i16, y: i16, size: i16| line(vec![p(x, y), p(x + size, y), p(x + size, y + size), p(x, y + size), p(x, y)]);
    let feature = |geometry, id, class: &str| Feature {
        geometry,
        properties: Arc::new(PropertyMap::from([
            ("class".to_owned(), mln_style::feature::Value::String(class.to_owned())),
            ("admin_level".to_owned(), mln_style::feature::Value::Uint(2)),
            (
                "nested".to_owned(),
                mln_style::feature::Value::Array(vec![
                    mln_style::feature::Value::Double(0.5),
                    mln_style::feature::Value::Null,
                ]),
            ),
        ])),
        id,
    };
    let features = vec![
        feature(None, Identifier::Null, "empty"),
        feature(Some(Geometry::Point(p(100, 100).into())), Identifier::Uint(1), "point"),
        feature(
            Some(Geometry::MultiPoint(MultiPoint(vec![p(200, 200).into(), p(300, 300).into()]))),
            Identifier::Int(-2),
            "points",
        ),
        feature(Some(Geometry::LineString(line(vec![p(0, 0), p(4096, 4096)]))), Identifier::Double(3.5), "line"),
        feature(
            Some(Geometry::MultiLineString(MultiLineString(vec![
                line(vec![p(0, 4096), p(4096, 0)]),
                line(vec![p(0, 2048), p(4096, 2048)]),
            ]))),
            Identifier::String("four".to_owned()),
            "lines",
        ),
        feature(
            Some(Geometry::Polygon(Polygon::new(square(500, 500, 1000), vec![square(700, 700, 200)]))),
            Identifier::Uint(5),
            "polygon",
        ),
        feature(
            Some(Geometry::MultiPolygon(MultiPolygon(vec![
                Polygon::new(square(2000, 2000, 500), vec![]),
                Polygon::new(square(3000, 3000, 500), vec![]),
            ]))),
            Identifier::Uint(6),
            "polygons",
        ),
        feature(
            Some(Geometry::GeometryCollection(GeometryCollection(vec![
                Geometry::Point(p(50, 50).into()),
                Geometry::LineString(line(vec![p(1, 1), p(9, 9)])),
            ]))),
            Identifier::Uint(7),
            "collection",
        ),
    ];

    // Outside a codec, the features are written in full.
    let data = TileData::Features(Arc::new(features));
    let Ok(TileData::Features(decoded)) = mln_wire::from_slice(&mln_wire::to_vec(&data).unwrap()) else {
        panic!("not features")
    };
    let TileData::Features(features) = &data else { unreachable!() };
    assert_eq!(decoded, *features);

    // A GeoJSON tile's one layer is every source layer.
    cross(&layers(&[FILL, LINE, CIRCLE]), &data);
}

/// A `within` filter takes a tile's coordinates to lng/lat through the
/// world of the map, which crosses to the worker by its projection's name:
/// in the identity, the point three quarters across tile 0/0/0 and a
/// quarter down is at 45 E, 45 N, inside the square around it, where Web
/// Mercator's formulas put it at 90 E, 66.5 N, outside.
#[test]
fn filters_cross_in_the_world_of_the_map() {
    use mln_style::feature::{Feature, Identifier, PropertyMap};

    let point = Feature {
        geometry: Some(geo_types::Geometry::Point(geo_types::Point::new(6144, 2048))),
        properties: Arc::new(PropertyMap::new()),
        id: Identifier::Null,
    };
    let data = TileData::Features(Arc::new(vec![point]));
    let within = layers(&[r#"{"id": "within", "type": "circle", "source": "s", "filter": ["within",
        {"type": "Polygon", "coordinates": [[[44, 44], [46, 44], [46, 46], [44, 46], [44, 44]]]}]}"#]);
    let identity = crate::tests::registry().style().projection("identity").cloned().expect("the identity");

    let style = style_in(&within, identity);
    let mut codec = ThroughCodec::new();
    let result = lay_out(&style, &data, |run| codec.run(&run)).result;
    assert_eq!(result.layer_render_data.len(), 1);
    assert_eq!(comparable(&lay_out(&style, &data, direct_result).result), comparable(&result));

    let in_mercator = lay_out(&style_in(&within, WorldMapping::default()), &data, |run| codec.run(&run));
    assert_eq!(in_mercator.result.layer_render_data.len(), 0);
}

/// A fill layer whose color the tile's render layer is transitioning from
/// data-driven to constant: the job gets the properties as the render layer
/// evaluated them, mid-transition, and the layout's render data has them
/// back.
#[test]
fn properties_cross_while_a_paint_property_transitions() {
    use std::time::Duration;

    use mln_style::property::evaluation::ZoomHistory;

    let constant = FILL.replace(r#"["case", ["has", "class"], "red", "rgba(0, 0, 255, 0.678)"]"#, r#""red""#);
    let mut render_layer = crate::tests::render_layer(convert(FILL).style());
    let start = crate::tests::start_time();
    let at = |now| PropertyEvaluationParameters::with_zoom_history(ZoomHistory::default(), Some(now), Duration::ZERO);
    render_layer.transition(&TransitionParameters::new(Some(start), TransitionOptions::default()));
    render_layer.evaluate(&at(start));
    let transition = TransitionOptions::new(Some(Duration::from_millis(300)), None, true);
    render_layer.restyle(&TransitionParameters::new(Some(start), transition), convert(&constant).style());
    render_layer.evaluate(&at(start + Duration::from_millis(100)));
    let transitioning = Arc::clone(&render_layer.base().evaluated_properties);
    assert!(!EvaluatedLayer::<Fill>::recover(&transitioning).unwrap().paint.fill_color.is_constant());

    let mut codec = ThroughCodec::new();
    let style = style(std::slice::from_ref(&transitioning));
    let JobResult::Laid(output) = codec.run(&job(&style, full(&tile_data()), Resolved::default())) else {
        panic!("not a layout");
    };
    assert!(std::ptr::addr_eq(output.result.layer_render_data.get("water").unwrap().layer, &raw const *transitioning));
}

/// A layout's render data has the layers of its job, not of a job sent
/// since.
#[test]
fn layouts_have_the_layers_they_answer() {
    let sent = style(&layers(&[FILL, LINE]));
    let newer = style(&layers(&[FILL, LINE]));

    let mut codec = ThroughCodec::new();
    let request = codec.map.encode_run(&job(&sent, full(&tile_data()), Resolved::default())).unwrap();
    let reply = codec.reply(request);
    codec.map.encode_run(&job(&newer, full(&tile_data()), Resolved::default())).unwrap();
    drop(newer);

    let (_, JobResult::Laid(output)) = codec.decode(reply) else {
        panic!("not a layout");
    };
    for (_, render_data) in output.result.layer_render_data.iter() {
        assert!(sent.layers.iter().any(|layer| std::ptr::addr_eq(&raw const **layer, render_data.layer)));
    }
}

/// The bytes of a frame and its payloads.
fn frame_len(frame: &Encoded) -> usize {
    frame.bytes.len() + frame.payloads.iter().map(Payload::len).sum::<usize>()
}

/// The keys of each table that a job's frame tells the worker to forget, in
/// the order of `Tables::all`.
fn forgotten(request: &Encoded) -> Vec<Vec<u64>> {
    let (_, body) = envelope::read_job_id(&request.bytes).unwrap();
    envelope::take(body).unwrap().0
}

/// A source's style travels once per worker instance, then by key; a new
/// version of it brings only the layers it changed, and the instance
/// forgets each value when it is gone on the map side.
#[test]
fn styles_and_layers_are_defined_once() {
    let mut map = MapCodec::new(crate::tests::registry());
    let data = DataInput::Cached(key(1));
    let layers = layers(&[FILL, LINE]);
    let first_style = style(&layers);
    let first = map.encode_run(&job(&first_style, data_input(&data), Resolved::default())).unwrap();
    let second = map.encode_run(&job(&first_style, data_input(&data), Resolved::default())).unwrap();
    let (first, second) = (first.bytes.len(), second.bytes.len());
    assert!(second * 5 < first, "{first} bytes, then {second}");

    // Evaluated again (another zoom), the line layer's properties travel
    // again, but not the layer or its expressions, and the fill layer by key.
    let mut line = crate::tests::render_layer(&layers[1].shared_style());
    line.evaluate(&PropertyEvaluationParameters::new(1.0));
    let again = style(&[Arc::clone(&layers[0]), Arc::clone(&line.base().evaluated_properties)]);
    drop(line);
    let third = map.encode_run(&job(&again, data_input(&data), Resolved::default())).unwrap();
    let third = third.bytes.len();
    assert!(third < first / 2 && third > second);

    // Once nothing holds the line layer, the instance forgets it, its
    // expression, its properties as evaluated twice, both styles, and the
    // last job's set of images (each job here has its own).
    drop((first_style, again));
    let fill_only = style(&layers[..1]);
    drop(layers);
    let forget = forgotten(&map.encode_run(&job(&fill_only, data_input(&data), Resolved::default())).unwrap());
    let counts: Vec<usize> = forget.iter().map(Vec::len).collect();
    // Source styles, sets of images, layers, evaluated layers, expressions,
    // ancestors, layer resources.
    assert_eq!(counts, [2, 1, 1, 2, 1, 0, 0]);
}

fn data_input(data: &DataInput) -> DataInput {
    match data {
        DataInput::Cached(key) => DataInput::Cached(*key),
        DataInput::Full { key, data } => DataInput::Full { key: *key, data: data.clone() },
    }
}

/// A job's answer crosses as positions: no glyph bitmaps or image pixels, so
/// a CJK tile's resume stays small.
#[test]
fn answers_cross_without_pixels() {
    let mut map = MapCodec::new(crate::tests::registry());
    let ids = (0..256).map(crate::text::glyph::GlyphID::new).collect();
    let dependencies = Dependencies {
        glyphs: crate::text::glyph::GlyphDependencies {
            glyphs: [(vec!["Open Sans Regular".to_owned()], ids)].into_iter().collect(),
            shapes: mln_style::collections::VecMap::default(),
        },
        images: [("interstate_1".to_owned(), ImageType::Icon)].into_iter().collect(),
        unavailable_images: VecSet::new(),
        layer_resources: VecSet::new(),
    };
    let style = style(&layers(&[LABELS]));
    let empty = map.encode_run(&job(&style, DataInput::Cached(key(1)), Resolved::default())).unwrap();
    let resumed = map.encode_run(&job(&style, DataInput::Cached(key(1)), answer(&dependencies))).unwrap();
    // Positions and metrics: tens of bytes a glyph, where its bitmap is
    // hundreds.
    let extra = frame_len(&resumed) - frame_len(&empty);
    assert!(extra < 256 * 40, "{extra} bytes");
}

/// Evaluated values without a wire form.
struct Unknown(Arc<dyn mln_style::layer::ErasedLayerStyle>);

impl ErasedEvaluatedLayer for Unknown {
    fn entry(&self) -> &'static dyn crate::layer::layer_type::ErasedLayerType {
        crate::layer::layer_type::entry::<crate::tests::types::layers::TestFeatures<mln_style::layers::Line>>()
    }
    fn style(&self) -> &dyn mln_style::layer::ErasedLayerStyle {
        &*self.0
    }
    fn shared_style(&self) -> Arc<dyn mln_style::layer::ErasedLayerStyle> {
        Arc::clone(&self.0)
    }
    fn constants_mask(&self) -> u64 {
        0
    }
    fn evaluated_dependencies(&self) -> mln_style::expression::Dependency {
        mln_style::expression::Dependency::NONE
    }
    fn collect_evaluated_global_state_refs(&self, _refs: &mut VecSet<String>) {}
    fn write(&self, w: &mut mln_wire::Writer<'_>) {
        w.fail("no wire form".to_owned());
    }
}

/// A job that can't be encoded defines nothing: a layer that was new in it
/// is still defined with the next job.
#[test]
fn failed_jobs_define_nothing() {
    let mut map = MapCodec::new(crate::tests::registry());
    let fill = layer(FILL, 0.0);
    let unknown: Arc<dyn ErasedEvaluatedLayer> = Arc::new(Unknown(layer(LINE, 0.0).shared_style()));
    let failed = style(&[Arc::clone(&fill), unknown]);
    assert!(map.encode_run(&job(&failed, DataInput::Cached(key(1)), Resolved::default())).is_err());

    // Decoded without the failed job, the next one defines the layer.
    let request = map.encode_run(&job(&style(&[fill]), DataInput::Cached(key(1)), Resolved::default())).unwrap();
    let (_, body) = envelope::read_job_id(&request.bytes).unwrap();
    let Job::Layout(job) = WorkerCodec::new(crate::tests::registry()).decode_job(body, request.payloads).unwrap()
    else {
        panic!("not a layout job");
    };
    assert_eq!(job.style.layers[0].style().base().id, "water");
}

/// A worker whose registry lacks a layer type that a job names fails that
/// job's decoding.
#[test]
fn a_missing_layer_type_fails_its_job() {
    let mut map = MapCodec::new(crate::tests::registry());
    let request =
        map.encode_run(&job(&style(&layers(&[FILL])), DataInput::Cached(key(1)), Resolved::default())).unwrap();
    let (_, body) = envelope::read_job_id(&request.bytes).unwrap();

    let mut builder = crate::RegistryBuilder::new();
    mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_layer_type::<crate::tests::types::layers::TestFeatures<mln_style::layers::Line>>().unwrap();
    let Err(error) = WorkerCodec::new(builder.build()).decode_job(body, request.payloads) else {
        panic!("decoded a fill layer without its type");
    };
    assert!(error.contains("unknown layer type"), "{error}");
}

/// A host that can't decode a job's body replies `Failed` with the job's
/// id, which the map side reads before the body.
#[test]
fn an_undecodable_body_fails_its_job() {
    let replies = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink = Arc::clone(&replies);
    let host = TileWorkerHost::new(crate::tests::registry(), move |reply| sink.lock().push(reply));
    let mut request = Vec::new();
    envelope::write_job_header(&mut request, &id(4));
    request.extend_from_slice(&[0xff; 16]);
    host.handle(Encoded::from(request));

    let reply = replies.lock().pop().expect("a reply");
    let (job, JobResult::Failed(error)) = ThroughCodec::new().decode(reply) else {
        panic!("not a failure");
    };
    assert_eq!(job, id(4));
    assert!(error.to_string().contains("a tile worker request"), "{error}");

    // A frame without a job id can't be answered: the host replies with
    // nothing, which the map side takes as the instance lost.
    host.handle(Encoded::from(vec![1, 2]));
    assert_eq!(replies.lock().pop(), Some(Encoded::default()));
}

/// A worker keeps the data of its jobs up to its budget, least recently
/// used first out, and a job that names data it no longer has answers
/// `NeedsData`.
#[test]
fn evicted_data_needs_sending_again() {
    let data = tile_data();
    let size = match &data {
        TileData::Mvt(tile) => tile.bytes().len(),
        _ => unreachable!(),
    };
    let style = style(&layers(&[FILL]));
    let full_load = |load| DataInput::Full { key: key(load), data: Some(data.clone()) };
    for (budget, first_evicted) in [(0, true), (size * 3 / 2, true), (size * 2, false)] {
        let replies = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = Arc::clone(&replies);
        let registry = crate::tests::registry();
        let mut map = MapCodec::new(Arc::clone(&registry));
        let host = TileWorkerHost::with_cache_bytes(registry, budget, move |reply| sink.lock().push(reply));
        let mut run = |data| {
            host.handle(map.encode_run(&job(&style, data, Resolved::default())).unwrap());
            let reply = replies.lock().pop().expect("a reply");
            let (_, _, body) = envelope::read_reply_header(&reply.bytes).unwrap();
            map.decode_result(body, reply.payloads)
        };
        assert!(matches!(run(full_load(1)), JobResult::Laid(_)));
        // Even a tile larger than the budget can resume from its cached data.
        assert!(matches!(run(DataInput::Cached(key(1))), JobResult::Laid(_)));
        assert!(matches!(run(full_load(2)), JobResult::Laid(_)));
        assert_eq!(matches!(run(DataInput::Cached(key(1))), JobResult::NeedsData), first_evicted);
        assert!(matches!(run(DataInput::Cached(key(2))), JobResult::Laid(_)));
    }
}

/// The tiles cut from one ancestor share its data, which crosses to a worker
/// once for them all, and goes when nothing on the map side holds it.
#[test]
fn an_ancestor_crosses_once_for_its_cut_tiles() {
    use crate::tile::cut::{Ancestor, Cut, CutData};

    let mut map = MapCodec::new(crate::tests::registry());
    let style = style(&layers(&[FILL]));
    let ancestor = Arc::new(Ancestor::new(tile_data()));
    let cut = |x| TileData::Cut(Arc::new(CutData::new(Arc::clone(&ancestor), Cut { dz: 1, x, y: 0 })));
    let first = frame_len(&map.encode_run(&job(&style, full(&cut(0)), Resolved::default())).unwrap());
    let second = frame_len(&map.encode_run(&job(&style, full(&cut(1)), Resolved::default())).unwrap());
    assert!(second * 5 < first, "{first} bytes, then {second}");

    drop(ancestor);
    let forget = forgotten(&map.encode_run(&job(&style, DataInput::Cached(key(1)), Resolved::default())).unwrap());
    assert_eq!(forget.last().map(Vec::len), Some(1));
}

/// A PNG of opaque pixels that differ from their neighbours.
fn png(width: u32, height: u32) -> Arc<Vec<u8>> {
    let mut image = PremultipliedImage::new(mln_style::size::Size::new(width, height));
    for (i, pixel) in image.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *pixel = [(i % 251) as u8, (i / 7 % 253) as u8, (i * 3 % 255) as u8, 255];
    }
    Arc::new(crate::image::encode_png(&image))
}

/// A decode job of tile 0/0/0.
fn decode_job(job: Job) -> Run {
    Run { id: id(1), job, superseded: Arc::default() }
}

/// A raster tile's image crosses as it decodes directly, its encoded bytes
/// and its pixels as payloads, and a decoding error crosses as the tile's.
#[test]
fn raster_decodes_cross() {
    for data in [Arc::new(fixture("test/fixtures/annotations/emerald.png")), png(64, 64)] {
        let raster = || decode_job(Job::Raster { data: Payload::Shared(Arc::clone(&data)), pixels: false });
        let (JobResult::Raster(direct), JobResult::Raster(through)) =
            (direct_result(raster()), ThroughCodec::new().run(&raster()))
        else {
            panic!("not images");
        };
        assert!(direct.pixels().is_some_and(PremultipliedImage::valid));
        assert_eq!(through, direct);
    }

    let mut codec = ThroughCodec::new();
    let data = png(64, 64);
    let request = codec
        .map
        .encode_run(&decode_job(Job::Raster { data: Payload::Shared(Arc::clone(&data)), pixels: false }))
        .unwrap();
    assert_eq!(request.payloads, [Payload::Shared(data)], "the encoded image travels as a payload, shared");
    let reply = codec.reply(request);
    assert_eq!(reply.payloads.len(), 1, "the pixels travel as a payload");
    assert!(reply.bytes.len() < 64);

    let garbage = || decode_job(Job::Raster { data: Payload::Bytes(b"not an image".to_vec()), pixels: false });
    let (JobResult::Failed(direct), JobResult::Failed(through)) =
        (direct_result(garbage()), ThroughCodec::new().run(&garbage()))
    else {
        panic!("not errors");
    };
    assert_eq!(through.to_string(), direct.to_string());
}

/// A raster-dem tile's DEM crosses with its border, as it decodes directly,
/// and the `DEMData` constructor's error crosses as the tile's.
#[test]
fn dem_decodes_cross() {
    use mln_style::tileset::RasterEncoding;
    let custom = RasterEncoding::Custom { red_factor: 0.0, green_factor: 25.6, blue_factor: 0.1, base_shift: 3446.4 };
    for encoding in [RasterEncoding::Mapbox, RasterEncoding::Terrarium, custom] {
        let dem = || decode_job(Job::Dem { data: Payload::Shared(png(16, 16)), encoding });
        let (JobResult::Dem(direct), JobResult::Dem(through)) = (direct_result(dem()), ThroughCodec::new().run(&dem()))
        else {
            panic!("not DEMs");
        };
        assert_eq!((through.dim, through.stride, through.encoding), (16, 18, encoding));
        assert_eq!(through.range(), direct.range());
        assert!(direct.range().0 < direct.range().1, "{encoding:?}: the pixels differ");
        assert_eq!(through.image().data, direct.image().data);
        assert_eq!(through.get(-1, 3), through.get(0, 3), "the border repeats the edge");
    }

    let not_square = || decode_job(Job::Dem { data: Payload::Shared(png(16, 8)), encoding: RasterEncoding::Mapbox });
    let JobResult::Failed(error) = ThroughCodec::new().run(&not_square()) else {
        panic!("not an error");
    };
    assert_eq!(error.to_string(), "raster-dem tiles must be square.");
}

/// A DEM the map side can't read back fails its job: sizes whose byte
/// counts overflow 32 bits, or members `DEMData::new` can't make.
#[test]
fn malformed_dems_fail() {
    use mln_style::bitmap::PremultipliedImage;
    use mln_style::size::Size;
    use mln_style::tileset::RasterEncoding;

    /// What a `JobResult::Dem` crosses as, with a `DEMData` of any members.
    #[derive(mln_wire::Wire)]
    enum Malformed {
        _Laid,
        _NeedsDeps,
        _NeedsData,
        _Raster,
        Dem(i32, i32, RasterEncoding, PremultipliedImage),
    }

    let image = |size, bytes| PremultipliedImage::from_vec(Size::new(size, size), vec![0; bytes]);
    let dems = [
        (4, 5, image(6, 6 * 6 * 4)),
        (-1, 1, image(1, 4)),
        (i32::MAX, 1, image(1, 4)),
        (32766, 32768, image(32768, 0)),
    ];
    let decode = |dim, stride, image| {
        let mut bytes = Vec::new();
        envelope::append(&mut bytes, &Malformed::Dem(dim, stride, RasterEncoding::Mapbox, image), ()).unwrap();
        MapCodec::new(crate::tests::registry()).decode_result(&bytes, Vec::new())
    };
    for (dim, stride, image) in dems {
        let JobResult::Failed(_) = decode(dim, stride, image) else {
            panic!("dim {dim}, stride {stride}: not a failure");
        };
    }
    // The members `new` makes read back.
    let JobResult::Dem(dem) = decode(2, 4, image(4, 4 * 4 * 4)) else {
        panic!("a well-formed DEM fails");
    };
    assert_eq!((dem.dim, dem.stride), (2, 4));
}

/// A plugin resource decode job crosses the wire codec with sub-resource
/// discovery, transferable large buffers, and host-decoded images.
#[test]
fn resource_decodes_cross() {
    use mln_style::error::Error;
    use mln_style::layer::dynamic::{
        DynamicDefault, DynamicLayerDesc, DynamicPropertyDesc, DynamicStyleLayerType, ResourceSpec, ResourceUse,
    };
    use mln_style::layer::{LayerTypeInfo, PropertyScope, SourceKind};

    use crate::RegistryBuilder;
    use crate::layer::dynamic::{
        DynamicLayerConfig, DynamicLayerHandler, DynamicLayerInstance, DynamicLayerType, DynamicLayerValues,
    };
    use crate::layer::layer_resource::ResourceDecodeBuilder;

    struct WireResourceHandler;
    struct EmptyInstance;
    impl DynamicLayerInstance for EmptyInstance {}
    impl DynamicLayerHandler for WireResourceHandler {
        fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(EmptyInstance)
        }

        fn decode_resource(
            &self,
            kind: u32,
            url: &str,
            bytes: &[u8],
            out: &mut ResourceDecodeBuilder,
        ) -> Result<(), Error> {
            out.set_layout(&[kind as u8]);
            out.add_buffer(url.as_bytes());
            let mut large_buf = vec![0xAB; 8192];
            large_buf[..bytes.len()].copy_from_slice(bytes);
            out.add_buffer(&large_buf);
            let encoded_png = png(16, 16);
            out.add_encoded_image(&encoded_png, true);
            out.add_encoded_image(&encoded_png, false);
            Ok(())
        }
    }

    let style = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:wire-resource", source: SourceKind::Geometry, from_json: true },
        properties: vec![DynamicPropertyDesc {
            name: "model",
            scope: PropertyScope::Layout,
            data_driven: true,
            default: DynamicDefault::String(""),
            attribute: None,
            paint_lays_out: false,
            resource: Some(ResourceSpec { usage: ResourceUse::DRAW, kind: 7 }),
            transitions: false,
        }],
        reports_content_elevation: false,
    })
    .unwrap();
    let layer_type = DynamicLayerType::leak(DynamicLayerConfig::new(style), Arc::new(WireResourceHandler));
    let mut builder = RegistryBuilder::new();
    builder.add_dynamic_layer_type(layer_type).unwrap();
    let registry = builder.build();

    let mut codec = ThroughCodec::of(&registry);
    let run = Run {
        id: JobId::Resource(1),
        job: Job::Resource {
            layer_type,
            kind: 7,
            url: "https://example.com/a.glb".to_owned(),
            bytes: Arc::new(b"GEOM".to_vec()),
        },
        superseded: Arc::default(),
    };
    let request = codec.map.encode_run(&run).unwrap();
    let reply = codec.reply(request);
    assert!(!reply.payloads.is_empty(), "large buffer / images travel as transferable payloads");
    let (reply_id, JobResult::Resource(decoded)) = codec.decode(reply) else {
        panic!("expected Resource");
    };
    assert_eq!(reply_id, JobId::Resource(1));
    assert_eq!(decoded.layout, [7]);
    assert_eq!(decoded.buffers.len(), 2);
    assert_eq!(decoded.buffers[0].bytes, b"https://example.com/a.glb");
    assert_eq!(decoded.buffers[1].bytes.len(), 8192);
    assert_eq!(&decoded.buffers[1].bytes[..4], b"GEOM");
    assert_eq!(decoded.images.len(), 2);
    assert_eq!((decoded.images[0].width, decoded.images[0].height, decoded.images[0].premultiplied), (16, 16, true));
    assert_eq!((decoded.images[1].width, decoded.images[1].height, decoded.images[1].premultiplied), (16, 16, false));
}

/// Resolved `LayoutResource` data crosses the worker codec once per worker
/// instance via `SharedLayoutResource` without calling `decode_resource` on
/// the tile layout worker.
#[test]
fn layout_resources_cross_without_reparsing() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mln_style::collections::VecMap;
    use mln_style::error::Error;
    use mln_style::layer::dynamic::{
        DynamicDefault, DynamicLayerDesc, DynamicPropertyDesc, DynamicStyleLayerType, ResourceSpec, ResourceUse,
    };
    use mln_style::layer::{LayerTypeInfo, PropertyScope, SourceKind};

    use crate::RegistryBuilder;
    use crate::layer::dynamic::{
        DynamicBucket, DynamicBuildCx, DynamicLayerConfig, DynamicLayerHandler, DynamicLayerInstance, DynamicLayerType,
        DynamicLayerValues,
    };
    use crate::layer::layer_resource::{LayoutResource, LayoutResourceKey, ResourceDecodeBuilder};

    struct LayoutOnlyHandler {
        decode_calls: Arc<AtomicUsize>,
    }
    struct EmptyInstance;
    impl DynamicLayerInstance for EmptyInstance {}
    impl DynamicLayerHandler for LayoutOnlyHandler {
        fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(EmptyInstance)
        }

        fn decode_resource(
            &self,
            _kind: u32,
            _url: &str,
            _bytes: &[u8],
            _out: &mut ResourceDecodeBuilder,
        ) -> Result<(), Error> {
            self.decode_calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn build_bucket(&self, cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, Error> {
            let layout = cx.layer_resource(5, "https://example.com/box.glb", false);
            // URL-only (`from_tile_data = true`) lookup finds style-authored remote URLs too.
            assert_eq!(layout.map(|r| r.id), cx.layer_resource(5, "https://example.com/box.glb", true).map(|r| r.id));
            let mut bucket = DynamicBucket::default();
            if let Some(res) = layout {
                bucket.metadata = res.bytes.clone();
            }
            Ok(Some(bucket))
        }
    }

    let decode_calls = Arc::new(AtomicUsize::new(0));
    let style_type = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:wire-layout-resource", source: SourceKind::Geometry, from_json: true },
        properties: vec![DynamicPropertyDesc {
            name: "model",
            scope: PropertyScope::Layout,
            data_driven: true,
            default: DynamicDefault::String("https://example.com/box.glb"),
            attribute: None,
            paint_lays_out: false,
            resource: Some(ResourceSpec { usage: ResourceUse::LAYOUT, kind: 5 }),
            transitions: false,
        }],
        reports_content_elevation: false,
    })
    .unwrap();
    let layer_type = DynamicLayerType::leak(
        DynamicLayerConfig::new(style_type),
        Arc::new(LayoutOnlyHandler { decode_calls: Arc::clone(&decode_calls) }),
    );
    let mut builder = RegistryBuilder::new();
    builder.add_dynamic_layer_type(layer_type).unwrap();
    let registry = builder.build();

    let json = serde_json::json!({
        "id": "models",
        "type": "test:wire-layout-resource",
        "source": "s",
        "source-layer": "water"
    });
    let mut err = ConversionError::default();
    let converted = convert_layer(registry.style(), &Convertible::from(&json), &mut err).unwrap();
    let mut render_layer =
        crate::layer::layer_type::ErasedLayerType::create_render_layer(layer_type, converted.style()).unwrap();
    render_layer.evaluate(&PropertyEvaluationParameters::new(0.0));
    let source_style = style(&[Arc::clone(&render_layer.base().evaluated_properties)]);
    let data = tile_data();

    let mut codec = ThroughCodec::of(&registry);
    // Pass 1: discover layout resource dependency.
    let JobResult::NeedsDeps(deps) = codec.run(&job(&source_style, full(&data), Resolved::default())) else {
        panic!("expected NeedsDeps");
    };
    let expected_key = LayoutResourceKey::new("test:wire-layout-resource", 5, "https://example.com/box.glb", false);
    assert!(deps.layer_resources.contains(&expected_key));

    // Pass 2: deliver pre-decoded LayoutResource twice (reused via SharedLayoutResource).
    let shared_layout = Arc::new(LayoutResource { id: 9, bytes: b"aabb-24-bytes".to_vec() });
    let mut resolved_map = VecMap::new();
    resolved_map.insert(expected_key, Some(Arc::clone(&shared_layout)));
    let resolved = Resolved { layer_resources: resolved_map, ..Resolved::default() };

    let JobResult::Laid(output) = codec.run(&job(&source_style, full(&data), resolved)) else {
        panic!("expected Laid");
    };
    assert_eq!(decode_calls.load(Ordering::Relaxed), 0, "tile layout worker must not re-run decode_resource");
    let laid = output.result.layer_render_data.laid(0).expect("laid bucket");
    let bucket = laid.bucket.downcast_ref::<DynamicBucket>().expect("DynamicBucket");
    assert_eq!(bucket.metadata, b"aabb-24-bytes");
}
