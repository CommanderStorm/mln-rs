// Which tiles a source requests as the camera moves, in what order, and
// which it keeps requesting.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mln_style::geo::{LatLng, LatLngBounds};
use mln_style::size::Size;
use mln_style::tileset::PartialTileset;
use parking_lot::Mutex;

use super::{PendingTileSource, SourceTest, Tiled, tiles_tileset};
use crate::camera::{CameraOptions, ViewProjection};
use crate::map::MapMode;
use crate::storage::stub_file_source::{ResponseType, StubFileSource};
use crate::storage::{FileSource, Kind, RequestOrder, Resource, Responder, Response};
use crate::tests::fixture_log::FixtureLog;
use crate::tile::OverscaledTileID;
use crate::tile_store::store::{StoreEvent, TileStore};

/// A tile that leaves the view while it loads goes on loading, and is the
/// one the view gets back when it turns back, as a map rotated back and
/// forth does at its corners: its request is neither cancelled nor made
/// again.
#[test]
fn tile_out_of_view_keeps_loading() {
    let mut test = SourceTest::new();
    test.transform.resize(Size::new(1024, 128)).unwrap();
    let file_source = Arc::new(PendingTileSource::default());
    let (requested, cancelled) = (Arc::clone(&file_source.requested), Arc::clone(&file_source.cancelled));
    let layers = Tiled::Vector.layers();
    let source = Tiled::Vector.source(tiles_tileset());
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let fs: Arc<dyn FileSource> = file_source;
    // Requests made so far, after an update with the camera at `bearing`.
    let mut turn = |test: &mut SourceTest, bearing: f64, needs_relayout: bool| {
        test.transform.jump_to(&CameraOptions {
            center: Some(LatLng::new(20.0, 20.0).unwrap()),
            zoom: Some(4.0),
            bearing: Some(bearing),
            ..Default::default()
        });
        let parameters = test.parameters(MapMode::Continuous, Some(Arc::clone(&fs)));
        render_source.update(&mut store, source.clone(), &layers, true, needs_relayout, &parameters);
        requested.lock().clone()
    };

    let unturned = turn(&mut test, 0.0, true);
    let turned = turn(&mut test, 90.0, false);
    assert!(turned.len() > unturned.len(), "turning shows other tiles");
    let back = turn(&mut test, 0.0, false);
    assert_eq!(turned, back, "no tile is requested again");
    assert!(cancelled.lock().is_empty(), "no request is cancelled");
}

/// A file source whose tile requests stay open: it answers those it is told
/// to, and records each cancellation.
#[derive(Default)]
struct OpenTileSource {
    /// Each request's zoom level, and its responder.
    open: Mutex<Vec<(i8, Responder)>>,
    cancelled: Arc<Mutex<Vec<(i8, i32, i32)>>>,
}

impl OpenTileSource {
    /// Answers the open requests of the tiles at `z` with a 1x1 image.
    fn answer_zoom(&self, z: i8) {
        let mut response = Response::new();
        let image = mln_style::bitmap::PremultipliedImage::new(Size::new(1, 1));
        response.data = Some(Arc::new(crate::image::encode_png(&image)));
        let open: Vec<Responder> =
            self.open.lock().iter().filter(|(zoom, _)| *zoom == z).map(|(_, responder)| responder.clone()).collect();
        for responder in open {
            responder.send(response.clone());
        }
    }
}

impl FileSource for OpenTileSource {
    fn load(&self, resource: &Resource, responder: Responder) {
        let data = resource.tile_data.as_ref().expect("only tiles are requested");
        let tile = (data.z, data.x, data.y);
        let cancelled = Arc::clone(&self.cancelled);
        responder.on_cancel(move || cancelled.lock().push(tile));
        self.open.lock().push((data.z, responder));
    }

    fn can_request(&self, _resource: &Resource) -> bool {
        true
    }
}

/// A view's tiles that load before the coarse tile prefetched for them keep
/// their requests, which the file source answers again as their data
/// expires: they stand in for the coarse tile until it loads, but they stay
/// the view's own.
#[test]
fn view_tiles_loaded_before_their_prefetched_parent_keep_their_requests() {
    let mut test = SourceTest::new();
    test.look_at(LatLng::default(), 1.0);
    let file_source = Arc::new(OpenTileSource::default());
    let layers = Tiled::Raster.layers();
    let source = Tiled::Raster.source(tiles_tileset());
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let key = render_source.tiles().expect("a tiled source");
    let fs: Arc<dyn FileSource> = Arc::<OpenTileSource>::clone(&file_source);
    let mut update = |test: &SourceTest, store: &mut TileStore, needs_relayout: bool| {
        let mut parameters = test.parameters(MapMode::Continuous, Some(Arc::clone(&fs)));
        parameters.prefetch_zoom_delta = 4;
        render_source.update(store, source.clone(), &layers, true, needs_relayout, &parameters);
    };
    let ideal_renderable = |store: &mut TileStore| {
        let tiles = store.source(key).expect("the source's tiles");
        let ideal: Vec<&crate::tile_store::tile::Tile> =
            tiles.cover().filter(|tile| tile.id.overscaled_z == 1).collect();
        !ideal.is_empty() && ideal.iter().all(|tile| tile.is_renderable())
    };

    update(&test, &mut store, true);
    let requested: Vec<i8> = file_source.open.lock().iter().map(|(zoom, _)| *zoom).collect();
    assert!(requested.contains(&0) && requested.contains(&1), "the view's tiles and their prefetched parent load");

    // The view's tiles load; their parent doesn't yet.
    file_source.answer_zoom(1);
    test.turn_until(&mut store, ideal_renderable);
    update(&test, &mut store, false);

    assert!(file_source.cancelled.lock().is_empty(), "no request is cancelled");
}

/// The requests for a view's tiles stand in the order the view needs them:
/// the coarse cover's, then the ideal cover's from the centre outwards. A
/// tile that leaves the view while it loads, and goes on loading next to it,
/// stands behind them all until the view comes back to it.
#[test]
fn tile_requests_follow_the_view() {
    const UNWANTED: u32 = u32::MAX;
    let mut test = SourceTest::new();
    // One ideal tile wide and several tall, so that a move of one tile to
    // the side leaves every ideal tile behind, next to the new ones.
    test.transform.resize(Size::new(256, 1024)).unwrap();
    let file_source = Arc::new(PendingTileSource::default());
    let (requested, orders) = (Arc::clone(&file_source.requested), Arc::clone(&file_source.orders));
    let layers = Tiled::Vector.layers();
    let source = Tiled::Vector.source(tiles_tileset());
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let fs: Arc<dyn FileSource> = file_source;
    // The tiles requested so far and where their requests stand now, after
    // an update with the camera at `center`.
    let mut look_at = |test: &mut SourceTest, center: LatLng, needs_relayout: bool| {
        test.look_at(center, 6.0);
        let mut parameters = test.parameters(MapMode::Continuous, Some(Arc::clone(&fs)));
        parameters.prefetch_zoom_delta = 4;
        render_source.update(&mut store, source.clone(), &layers, true, needs_relayout, &parameters);
        let orders: Vec<u32> = orders.lock().iter().map(RequestOrder::get).collect();
        (requested.lock().clone(), orders)
    };

    // The middle of the zoom 6 tile column `x`.
    let column = |x: f64| LatLng::new(20.0, -180.0 + (x + 0.5) * 360.0 / 64.0).unwrap();
    let here = column(35.0);
    let (tiles, first) = look_at(&mut test, here, true);
    let coarse: Vec<u32> = tiles.iter().zip(&first).filter(|(tile, _)| tile.0 == 2).map(|(_, order)| *order).collect();
    let ideal: Vec<u32> = tiles.iter().zip(&first).filter(|(tile, _)| tile.0 == 6).map(|(_, order)| *order).collect();
    assert_eq!(coarse.len() + ideal.len(), tiles.len());
    assert!(!coarse.is_empty() && ideal.len() > 1, "the view has coarse tiles and several ideal ones");
    assert!(coarse.iter().all(|order| *order > 0), "a tile's request comes after the requests that set no order");
    assert!(coarse.iter().max() < ideal.iter().min(), "the coarse tiles come first");
    assert!(ideal.is_sorted_by(|a, b| a < b), "the ideal tiles come in the cover's order");
    assert!(ideal.iter().all(|order| *order < UNWANTED));

    let first_tiles = tiles;
    let (tiles, second) = look_at(&mut test, column(36.0), false);
    assert!(tiles.len() > first.len(), "the new view needs other tiles");
    for ((tile, before), after) in first_tiles.iter().zip(&first).zip(&second) {
        if tile.0 == 6 {
            assert_eq!(*after, UNWANTED, "the tiles left behind come last");
        } else {
            assert_eq!(after, before, "the coarse tile stays in view");
        }
    }
    assert!(second[first.len()..].iter().all(|order| *order < UNWANTED));

    let (back_tiles, back) = look_at(&mut test, here, false);
    assert_eq!(back_tiles, tiles, "no tile is requested again");
    assert_eq!(back[..first.len()], first, "the first view's tiles stand as they did");
    assert!(back[first.len()..].iter().all(|order| *order == UNWANTED));
}

/// A source's bounds pick its tiles in the grid of the projection the map
/// draws in.
#[test]
fn bounds_pick_tiles_in_the_grid_of_the_maps_projection() {
    // Lng 0 to 45 and lat 45 to 80: at zoom 3, rows 0 and 1 of the identity's
    // grid, whose row 2 starts at lat 45, and rows 1 and 2 of Mercator's.
    let bounds = LatLngBounds::hull(LatLng::new(45.0, 0.0).unwrap(), LatLng::new(80.0, 45.0).unwrap());
    // The tiles requested for a view of zoom 3 at lat 45 in `world`, which
    // shows columns 4 and 5 of rows 1 and 2 in the identity, and of rows 2
    // and 3 in Mercator.
    let requested_in = |world: mln_style::crs::WorldMapping| {
        let mut test = SourceTest::new();
        test.transform.set_projection(ViewProjection::Registered(world));
        test.look_at(LatLng::new(45.0, 22.5).unwrap(), 3.0);
        let file_source = Arc::new(PendingTileSource::default());
        let requested = Arc::clone(&file_source.requested);
        let layers = Tiled::Vector.layers();
        let source = Tiled::Vector.source(PartialTileset { bounds: Some(bounds), ..tiles_tileset() });
        let mut store = test.store();
        let mut render_source = crate::tests::create_render_source(&source, &mut store);
        let parameters = test.parameters(MapMode::Continuous, Some(file_source));
        render_source.update(&mut store, source.clone(), &layers, true, true, &parameters);
        requested.lock().clone()
    };

    let identity = requested_in(crate::tests::crs::identity());
    assert!(identity.contains(&(3, 4, 1)), "{identity:?}");
    assert!(!identity.contains(&(3, 4, 2)), "{identity:?}");
    let mercator = requested_in(mln_style::crs::WorldMapping::default());
    assert!(mercator.contains(&(3, 4, 2)), "{mercator:?}");
}

/// A file source on `test`'s loop that answers each tile request through
/// `answer`, given the tile's x, and records the zoom of each request.
fn recording_source(
    test: &SourceTest,
    answer: impl Fn(i32) -> Response + Send + Sync + 'static,
) -> (Arc<dyn FileSource>, Arc<Mutex<Vec<i8>>>) {
    let file_source = StubFileSource::on_queue(&test.run_loop, ResponseType::Asynchronous);
    let zooms = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&zooms);
    file_source.set_response(Kind::Tile, move |resource| {
        let tile = resource.tile_data.as_ref()?;
        recorded.lock().push(tile.z);
        Some(answer(tile.x))
    });
    (file_source, zooms)
}

/// An empty answer, which marks the tile missing from the tileset when
/// `missing`.
fn empty_response(missing: bool) -> Response {
    let mut response = Response::new();
    response.no_content = true;
    response.tile_not_found = missing;
    response
}

/// A raster-dem source covers a fractional zoom with the tiles of the
/// nearest whole one.
#[test]
fn raster_dem_sources_request_the_tiles_of_the_rounded_zoom() {
    let mut test = SourceTest::new();
    test.look_at(LatLng::default(), 4.6);
    let (file_source, zooms) = recording_source(&test, |_| empty_response(false));
    let source = Tiled::RasterDem.source(tiles_tileset());
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let parameters = test.parameters(MapMode::Continuous, Some(file_source));
    render_source.update(&mut store, source.clone(), &Tiled::RasterDem.layers(), true, true, &parameters);
    test.turn_until(&mut store, |store| store.take_events().iter().any(|event| matches!(event, StoreEvent::Changed)));

    let zooms = zooms.lock();
    assert!(!zooms.is_empty());
    assert!(zooms.iter().all(|&z| z == 5), "{zooms:?}");
}

/// A source's maximum overscale factor stops the search for parents to
/// stand in for missing tiles that many zoom levels up, and the style warns
/// that it caps the prefetch.
#[test]
fn the_max_overscale_factor_stops_the_parents_a_source_requests() {
    let mut test = SourceTest::new();
    test.look_at(LatLng::default(), 8.0);
    let log = FixtureLog::new();
    // The tileset has no tiles, so the source requests parents in their place.
    let (file_source, zooms) = recording_source(&test, |_| empty_response(true));
    let layers = Tiled::Raster.layers();
    let source = Tiled::Raster.source(tiles_tileset());
    let mut common = *source.common();
    common.max_overscale_factor = Some(3);
    let source = source.with_common(common);
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let parameters = test.parameters(MapMode::Continuous, Some(file_source));
    render_source.update(&mut store, source.clone(), &layers, true, true, &parameters);

    // Each tile that changes updates the source again, until no tile it
    // wants loads.
    test.turn_until(&mut store, |store| {
        if !store.take_events().iter().any(|event| matches!(event, StoreEvent::Changed)) {
            return false;
        }
        render_source.update(store, source.clone(), &layers, true, true, &parameters);
        render_source.is_loaded(store)
    });

    assert_eq!(BTreeSet::from([5, 6, 7, 8]), zooms.lock().iter().copied().collect());
    assert_eq!(
        1,
        log.count(
            tracing::Level::WARN,
            "mln_style::style",
            "Parent tile overscale factor caps the prefetch delta delta=3"
        )
    );
    assert_eq!(0, log.unchecked_count());
}

/// A raster-dem source seen past its maxzoom draws its deepest tiles
/// larger, as a raster source does: zooming in keeps the maxzoom's tiles,
/// each with that zoom in its id, and requests none again.
#[test]
fn raster_dem_tiles_past_the_maxzoom_stay_at_their_zoom() {
    let mut test = SourceTest::new();
    test.transform.resize(Size::new(256, 256)).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&requests);
    let (file_source, _) = recording_source(&test, move |x| {
        counted.fetch_add(1, Ordering::SeqCst);
        let mut response = Response::new();
        response.data = Some(crate::tests::dem_png(x as u32));
        response
    });
    let layers = Tiled::RasterDem.layers();
    let source = Tiled::RasterDem.source(PartialTileset { max_zoom: Some(3), ..tiles_tileset() });
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);

    let mut relayout = true;
    // The view sees the middle of tile 3/4/3 alone.
    for zoom in [3.0, 4.0, 5.0, 6.0] {
        test.look_at(LatLng::new(21.9, 22.5).unwrap(), zoom);
        loop {
            let parameters = test.parameters(MapMode::Continuous, Some(Arc::clone(&file_source)));
            render_source.update(&mut store, source.clone(), &layers, true, relayout, &parameters);
            relayout = false;
            if render_source.is_loaded(&store) {
                break;
            }
            test.turn(&mut store);
        }
        let tiles = render_source.tiles().and_then(|key| store.source(key)).expect("the source's tiles");
        let cover: Vec<OverscaledTileID> = tiles.cover().map(|tile| tile.id).collect();
        assert_eq!(vec![OverscaledTileID::with_zxy(3, 0, 3, 4, 3)], cover, "at zoom {zoom}");
        assert_eq!(1, requests.load(Ordering::SeqCst), "tile requests by zoom {zoom}");
    }
}
