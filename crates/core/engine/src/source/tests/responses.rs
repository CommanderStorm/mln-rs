// What the answers to a source's tile requests become, and what a source
// without a cover waits for.

use std::sync::Arc;

use mln_style::geo::LatLng;
use mln_style::tile_id::CanonicalTileID;
use mln_style::tileset::PartialTileset;

use super::{SourceTest, Tiled, tiles_tileset};
use crate::map::MapMode;
use crate::storage::response::{Reason, ResourceError};
use crate::storage::stub_file_source::{ResponseType, StubFileSource};
use crate::storage::{FileSource, Kind, Response};
use crate::tile::OverscaledTileID;
use crate::tile_store::contents::Contents;
use crate::tile_store::store::{StoreEvent, TileStore};

/// The errors `store` reported, with their sources and tiles, and whether
/// it reported a change.
fn take_errors(store: &mut TileStore) -> (Vec<(String, OverscaledTileID, String)>, bool) {
    let mut changed = false;
    let mut errors = Vec::new();
    for event in store.take_events() {
        match event {
            StoreEvent::Changed => changed = true,
            StoreEvent::Error { source, tile, error } => errors.push((source, tile, error.to_string())),
            StoreEvent::Action { .. } => {}
        }
    }
    (errors, changed)
}

/// An empty answer is a tile that changed, drawing nothing; a failed one is
/// the tile's error, and so is one whose data doesn't decode.
#[test]
fn a_tile_answer_becomes_a_change_or_the_tiles_error() {
    /// What the source reports of the tile: a change without errors, or the
    /// error, whose text is `None` where the image decoder words it.
    enum Reported {
        Change,
        Error(Option<&'static str>),
    }
    let empty = || Response { no_content: true, ..Response::new() };
    let failed = || Response {
        error: Some(Box::new(ResourceError::new(Reason::Other, "Failed by the test case"))),
        ..Response::new()
    };
    let corrupt = || Response { data: Some(Arc::new(b"CORRUPTED".to_vec())), ..Response::new() };
    let cases = [
        (Tiled::Raster, empty(), Reported::Change),
        (Tiled::RasterDem, empty(), Reported::Change),
        (Tiled::Vector, empty(), Reported::Change),
        (Tiled::Raster, failed(), Reported::Error(Some("Failed by the test case"))),
        (Tiled::RasterDem, failed(), Reported::Error(Some("Failed by the test case"))),
        (Tiled::Vector, failed(), Reported::Error(Some("Failed by the test case"))),
        (Tiled::Raster, corrupt(), Reported::Error(None)),
        (Tiled::RasterDem, corrupt(), Reported::Error(None)),
        (Tiled::Vector, corrupt(), Reported::Error(Some("protobuf decode error: invalid wire type: 7"))),
    ];
    for (kind, response, reported) in cases {
        let mut test = SourceTest::new();
        // Inside one world copy, whose one tile answers.
        test.look_at(LatLng::default(), 0.25);
        let file_source = StubFileSource::on_queue(&test.run_loop, ResponseType::Asynchronous);
        file_source.set_response(Kind::Tile, move |_| Some(response.clone()));
        let source = kind.source(tiles_tileset());
        let mut store = test.store();
        let mut render_source = crate::tests::create_render_source(&source, &mut store);
        let fs: Arc<dyn FileSource> = file_source;
        let parameters = test.parameters(MapMode::Continuous, Some(fs));
        render_source.update(&mut store, source.clone(), &kind.layers(), true, true, &parameters);
        test.turn_until(&mut store, |store| render_source.is_loaded(store));

        let (errors, changed) = take_errors(&mut store);
        let root = OverscaledTileID::from_zxy(0, 0, 0);
        match reported {
            Reported::Change => {
                assert!(changed, "{kind:?}");
                assert_eq!(errors, [], "{kind:?}");
            }
            Reported::Error(message) => {
                let [(source, tile, error)] = &errors[..] else { panic!("{kind:?}: {errors:?}") };
                assert_eq!((source.as_str(), *tile), ("source", root), "{kind:?}");
                if let Some(message) = message {
                    assert_eq!(error, message, "{kind:?}");
                }
            }
        }
    }
}

/// A source with nothing to cover holds no frame back, and reports no
/// error; one that comes to cover tiles waits for them, until its origin
/// clears them.
#[test]
fn a_source_without_a_cover_is_loaded() {
    let test = SourceTest::new();
    let file_source: Arc<dyn FileSource> = StubFileSource::on_queue(&test.run_loop, ResponseType::Asynchronous);
    // The tests' tileset sources cover nothing while their tileset lists no
    // tiles, and clear their tiles when it changes.
    let without_tiles = Tiled::Vector.source(PartialTileset { tiles: Some(Vec::new()), ..Default::default() });
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&without_tiles, &mut store);
    let parameters = test.parameters(MapMode::Continuous, Some(file_source));
    let layers = Tiled::Vector.layers();

    for (source, loaded) in
        [(&without_tiles, true), (&Tiled::Vector.source(tiles_tileset()), false), (&without_tiles, true)]
    {
        render_source.update(&mut store, source.clone(), &layers, true, false, &parameters);
        assert_eq!(loaded, render_source.is_loaded(&store));
    }
    assert_eq!(take_errors(&mut store).0, []);
}

/// Raster-dem tiles that meet at the antimeridian, in two copies of the
/// world, backfill each other's borders as neighbours in one copy do.
#[test]
fn raster_dem_borders_across_a_world_wrap() {
    let mut test = SourceTest::new();
    test.look_at(LatLng::new(0.0, 180.0).unwrap(), 2.0);
    let file_source = StubFileSource::on_queue(&test.run_loop, ResponseType::Asynchronous);
    file_source.set_response(Kind::Tile, |resource| {
        let tile = resource.tile_data.as_ref()?;
        Some(Response { data: Some(crate::tests::dem_png(tile.x as u32)), ..Response::new() })
    });
    let layers = Tiled::RasterDem.layers();
    let source = Tiled::RasterDem.source(tiles_tileset());
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    let key = render_source.tiles().expect("the source's tiles");
    let fs: Arc<dyn FileSource> = file_source;
    let mut relayout = true;
    loop {
        // The store backfills the tiles as their DEMs arrive.
        let parameters = test.parameters(MapMode::Continuous, Some(Arc::clone(&fs)));
        render_source.update(&mut store, source.clone(), &layers, true, relayout, &parameters);
        relayout = false;
        if store.source(key).is_some_and(|source| source.slots().next().is_some()) && render_source.is_loaded(&store) {
            break;
        }
        test.turn(&mut store);
    }

    let source = store.source(key).expect("the source's tiles");
    let tile = |x| {
        let tile = source
            .slots()
            .map(|slot| &slot.tile)
            .find(|tile| tile.id.canonical == CanonicalTileID::new(2, x, 1))
            .unwrap_or_else(|| panic!("no tile 2/{x}/1"));
        let Some(Contents::Dem(dem)) = tile.contents() else { panic!("tile 2/{x}/1 has no DEM") };
        (tile.id.wrap, dem.dem())
    };
    // The east edge of a copy of the world, and the west edge of the copy
    // east of it.
    let ((east_wrap, east), (west_wrap, west)) = (tile(3), tile(0));
    assert_eq!(west_wrap, east_wrap + 1);
    for y in 0..16 {
        assert_eq!(east.get(16, y), west.get(0, y), "row {y} of the east tile's border");
        assert_eq!(west.get(-1, y), east.get(15, y), "row {y} of the west tile's border");
    }
}
