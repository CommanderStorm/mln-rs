// A GeoJSON source's tiles as its data changes: what they show meanwhile,
// and when they lay out.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use geo_types::Point;
use geojson::GeoJson;
use mln_style::Source;
use mln_style::feature::Feature;
use mln_style::geo::LatLng;
use mln_style::layer::Layer;
use mln_style::property::evaluation::PropertyEvaluationParameters;
use mln_style::source::SourceData;
use mln_style::sources::GeoJsonSourceType;
use mln_style::sources::geojson::{GeoJSONOptions, GeoJsonSourceOptions, geojson_source};
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;

use super::{SourceTest, circle_layers, edited};
use crate::exec::pool::{Pool, TaskGroup};
use crate::layer::layer_type::ErasedEvaluatedLayer;
use crate::map::MapMode;
use crate::source::render_source::RenderSource;
use crate::tests::types::geojson::{TestGeoJson, create_geojson_data, set_data};
use crate::tests::{OneTile, map_settings};
use crate::tile::OverscaledTileID;
use crate::tile_store::store::TileStore;
use crate::worker::tile_workers::{PoolWorkers, TileWorkers};

/// The GeoJSON of `text`, cut into tiles.
fn data(text: &str, options: &GeoJSONOptions) -> Arc<TestGeoJson> {
    create_geojson_data(text.parse::<GeoJson>().unwrap(), options).unwrap()
}

/// A point at 1.1, 1.1.
const POINT: &str =
    r#"{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1.1, 1.1]}}"#;

/// A source with nothing to make tiles from keeps the tiles it has, still
/// loading, until its origin clears them, and is then loaded.
#[test]
fn a_source_without_data_keeps_its_tiles_until_they_are_cleared() {
    let test = SourceTest::new();
    let geojson = data(POINT, &GeoJSONOptions::default());
    let mut source = edited(&geojson_source("source", GeoJSONOptions::default_options()), set_data("source", None));
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let layers = circle_layers();
    let parameters = test.parameters(MapMode::Continuous, None);

    // The tests' GeoJSON sources have no cover without data, and clear their
    // tiles when their synchronous updates turn on or off.
    for (edit, loaded) in [
        (set_data("source", Some(geojson)), false),
        (set_data("source", None), false),
        (GeoJsonSourceType::set_synchronous("source", true), true),
    ] {
        source = edited(&source, edit);
        render_source.update(&mut store, source.clone(), &layers, true, true, &parameters);
        assert_eq!(loaded, render_source.is_loaded(&store), "{source:?}");
    }
}

/// A clustered GeoJSON source rendered with a circle layer. Clustering
/// slices a tile within the call in either mode, so whether the tiles
/// complete within an update shows only how they lay out.
struct Clustered {
    options: Arc<GeoJSONOptions>,
    source: Source,
    store: TileStore,
    render_source: Box<dyn RenderSource>,
}

impl Clustered {
    fn new(test: &SourceTest, synchronous_update: bool) -> Self {
        let options = Arc::new(GeoJSONOptions { cluster: true, synchronous_update, ..Default::default() });
        let source = geojson_source("source", Arc::clone(&options));
        let mut store = test.store();
        let render_source = crate::tests::create_render_source(&source, &mut store);
        Clustered { options, source, store, render_source }
    }

    fn is_loaded(&self) -> bool {
        self.render_source.is_loaded(&self.store)
    }

    /// Turns the source's synchronous updates on or off.
    fn set_synchronous(&mut self, synchronous: bool) {
        self.source = edited(&self.source, GeoJsonSourceType::set_synchronous("source", synchronous));
    }

    /// Sets new data and updates the render source, as a frame would.
    fn update(&mut self, test: &SourceTest) {
        let data = data(&format!(r#"{{"type": "FeatureCollection", "features": [{POINT}]}}"#), &self.options);
        self.source = edited(&self.source, set_data("source", Some(data)));
        let parameters = test.parameters(MapMode::Continuous, None);
        self.render_source.update(&mut self.store, self.source.clone(), &circle_layers(), true, true, &parameters);
        // The end of the renderer's update.
        self.store.drive();
    }
}

/// Turning a GeoJSON source's synchronous updates on or off applies to the
/// tiles it has: synchronous tiles complete within the update that gives
/// them data, the others lay out in the background.
#[test]
fn synchronous_updates_apply_to_the_tiles_a_geojson_source_has() {
    let test = SourceTest::new();

    let mut synchronous = Clustered::new(&test, true);
    synchronous.update(&test);
    assert!(synchronous.is_loaded());
    synchronous.set_synchronous(false);
    synchronous.update(&test);
    assert!(!synchronous.is_loaded());

    let mut asynchronous = Clustered::new(&test, false);
    asynchronous.update(&test);
    assert!(!asynchronous.is_loaded());
    test.turn_until(&mut asynchronous.store, |store| asynchronous.render_source.is_loaded(store));
    asynchronous.set_synchronous(true);
    asynchronous.update(&test);
    assert!(asynchronous.is_loaded());
}

/// A GeoJSON source that turns synchronous while its tiles slice in the
/// background makes new tiles that slice the same data inline, and the
/// background slices' replies, to tiles that are gone, change nothing.
#[test]
fn a_geojson_source_slices_inline_while_a_background_slice_runs() {
    let mut test = SourceTest::new();
    // At zoom 3 the index slices its tiles on demand, which fills its tile cache.
    test.look_at(LatLng::default(), 3.0);

    // Unclustered data slices on the store's pool while the source is
    // asynchronous: a pool that holds its tasks until the test runs them.
    let pool = Pool::local();
    let queued = Arc::new(AtomicBool::new(false));
    let woken = Arc::clone(&queued);
    pool.set_waker(Some(Arc::new(move || woken.store(true, Ordering::SeqCst))));
    let square = r#"{"type": "Polygon", "coordinates": [[[-10, -10], [10, -10], [10, 10], [-10, 10], [-10, -10]]]}"#;
    let source = geojson_source("source", GeoJSONOptions::default_options());
    let source = edited(&source, set_data("source", Some(data(square, &GeoJSONOptions::default()))));
    let mut store = crate::tests::pool_store(&TaskGroup::new(&pool));
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let layers = circle_layers();
    let update = |render_source: &mut Box<dyn RenderSource>, store: &mut TileStore, source: &Source| {
        render_source.update(store, source.clone(), &layers, true, true, &test.parameters(MapMode::Continuous, None));
        store.drive();
    };

    update(&mut render_source, &mut store, &source);
    assert!(queued.load(Ordering::SeqCst));
    assert!(!render_source.is_loaded(&store));

    // The queued slices run in the background while the source turns
    // synchronous and recreates its tiles, which slice the same index inline.
    let source = edited(&source, GeoJsonSourceType::set_synchronous("source", true));
    let background_pool = pool.clone();
    let background = std::thread::spawn(move || background_pool.run_all());
    update(&mut render_source, &mut store, &source);
    background.join().unwrap();
    assert!(render_source.is_loaded(&store));

    crate::tests::update(&mut store);
    assert!(render_source.is_loaded(&store));
}

/// A GeoJSON source of `data` over a continuous map.
fn source_of(data: Arc<TestGeoJson>) -> Source {
    let options = GeoJsonSourceOptions::new(Arc::default());
    Source::new("source", SourceData::<GeoJsonSourceType>::with_description(options, Arc::new(data)))
}

/// A circle layer as its render layer evaluates it, which the worker codec
/// can send to evaluate it again.
fn evaluated_circle_layer() -> Arc<dyn ErasedEvaluatedLayer> {
    let layer = Layer::new(crate::tests::registry().style(), "circle", "circle", "source").unwrap();
    let mut render_layer = crate::tests::render_layer(layer.style());
    render_layer.evaluate(&PropertyEvaluationParameters::new(0.0));
    Arc::clone(&render_layer.base().evaluated_properties)
}

/// A GeoJSON source's tiles that take new data keep showing what they laid
/// out until the new data lays out, so that nothing flickers, whether their
/// jobs run on a pool or in worker instances through the worker codec; one
/// reloaded for a relayout also waits for a style again.
#[test]
fn geojson_tiles_keep_their_layout_until_new_data_lays_out() {
    let point =
        || TestGeoJson::every_tile(vec![Feature { geometry: Some(Point::new(0i16, 0).into()), ..Feature::default() }]);
    let thread_pool = TaskGroup::new(&crate::tests::pool());
    let workers: [(&str, Box<dyn TileWorkers>); 2] = [
        ("a pool", Box::new(PoolWorkers::new(thread_pool.clone(), 8))),
        // Two instances, which the two tiles share.
        ("worker instances", Box::new(crate::tests::remote_workers(2))),
    ];
    let layer = evaluated_circle_layer();
    let ids = [OverscaledTileID::from_zxy(1, 0, 0), OverscaledTileID::from_zxy(1, 1, 0)];
    for (on, workers) in workers {
        let store = crate::tests::tile_store(&thread_pool, workers);
        let mut tiles = OneTile::with_origin(store, &source_of(point()), None, &ids, MapMode::Continuous);
        let style = crate::tests::style(std::slice::from_ref(&layer));
        for id in &ids {
            tiles.with_at(id, |tile| tile.set_style(&style, 1.0, SubdivisionGranularitySetting::none()));
        }
        tiles.settle(&ids);
        let shows_layout =
            |tiles: &mut OneTile, id| tiles.with_at(id, |tile| tile.parts().1.layer_properties_updated(&layer));
        for id in &ids {
            assert!(tiles.tile_at(id).is_renderable(), "on {on}");
            assert!(shows_layout(&mut tiles, id), "on {on}");
        }

        let (source, ctx) = tiles.store.source_mut(tiles.key).expect("the source");
        source.update_origin(&source_of(point()), ctx, &map_settings(MapMode::Continuous, None), false);
        assert!(!tiles.tile_at(&ids[0]).is_complete(), "on {on}");
        while !tiles.tile_at(&ids[0]).is_complete() {
            assert!(shows_layout(&mut tiles, &ids[0]), "on {on}");
            tiles.update();
        }
        assert!(tiles.tile_at(&ids[0]).is_renderable(), "on {on}");
        assert!(shows_layout(&mut tiles, &ids[0]), "on {on}");

        // A reload for a relayout drops a tile's style with its data: the
        // tile lays out anew only once it has a style again, and shows its
        // layout until then.
        let (source, ctx) = tiles.store.source_mut(tiles.key).expect("the source");
        source.update_origin(&source_of(point()), ctx, &map_settings(MapMode::Continuous, None), true);
        tiles.update();
        thread_pool.wait();
        tiles.update();
        assert!(!tiles.tile_at(&ids[0]).is_complete(), "on {on}");
        assert!(shows_layout(&mut tiles, &ids[0]), "on {on}");
        tiles.with_at(&ids[0], |tile| tile.set_style(&style, 1.0, SubdivisionGranularitySetting::none()));
        tiles.settle(&ids[..1]);
        assert!(shows_layout(&mut tiles, &ids[0]), "on {on}");
    }
    thread_pool.wait();
}
