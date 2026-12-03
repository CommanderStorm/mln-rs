// Which tiles a source requests for a map's tile options: the levels of
// detail it loads far from the camera, the coarser zoom it prefetches, and
// the one tile of tile mode. Each case takes its camera and options from the
// update a map publishes, so the map's settings, in the units it takes them
// in, are what the source sees.

use std::collections::BTreeSet;
use std::sync::Arc;

use mln_style::size::Size;
use mln_style::tileset::PartialTileset;

use super::{PendingTileSource, SourceTest, Tiled, tiles_tileset};
use crate::camera::CameraOptions;
use crate::map::{Map, MapMode, MapOptions, TileSettings};
use crate::render::update_parameters::UpdateParameters;
use crate::tile_store::tile_parameters::TileParameters;

/// The update that a map of `size` pixels square in `mode` publishes for a
/// style without sources in `projection`, after `tile` changes its tile
/// settings and `camera` moves it. A still mode's map publishes it for a
/// still image.
fn map_update(
    mode: MapMode,
    size: u32,
    projection: &str,
    tile: impl FnOnce(&mut TileSettings),
    camera: &CameraOptions,
) -> Arc<UpdateParameters> {
    let options = MapOptions { map_mode: mode, size: Size::new(size, size), ..MapOptions::default() };
    let file_source = Arc::new(PendingTileSource::default());
    let mut map =
        Map::with_file_source(file_source, options, crate::tests::registry(), &crate::tests::pool()).expect("map");
    crate::tests::hold_clock(&map.frame_clock());
    map.load_style_json(&format!(
        r#"{{"version":8,"projection":{{"type":"{projection}"}},"sources":{{}},"layers":[]}}"#
    ));
    let mut settings = map.snapshot().tile;
    tile(&mut settings);
    map.set_tile_settings(&settings);
    map.jump_to(camera);
    if mode != MapMode::Continuous {
        map.render_still().expect("a still image");
    }
    map.update_reader().latest().expect("an update").parameters
}

/// The tiles, as zoom, x and y, that one update of a fresh `kind` source of
/// `tileset` requests for the frame of `update`.
fn requested(update: &UpdateParameters, kind: Tiled, tileset: PartialTileset) -> Vec<(i8, i32, i32)> {
    let test = SourceTest::new();
    let file_source = Arc::new(PendingTileSource::default());
    let requested = Arc::clone(&file_source.requested);
    let parameters = TileParameters {
        pixel_ratio: update.pixel_ratio,
        view: &update.view,
        min_zoom: update.min_zoom,
        max_zoom: update.max_zoom,
        file_source: Some(file_source),
        mode: update.mode,
        time: update.time_point,
        prefetch_zoom_delta: update.prefetch_zoom_delta,
        tile_lod_min_radius: update.tile_lod_min_radius,
        tile_lod_scale: update.tile_lod_scale,
        tile_lod_pitch_threshold: update.tile_lod_pitch_threshold,
        tile_lod_zoom_shift: update.tile_lod_zoom_shift,
        tile_lod_mode: update.tile_lod_mode,
        subdivision_granularity: update.subdivision_granularity,
        global_state: None,
        font_faces: None,
        glyph_pbfs: true,
        placement_commits: 0,
        terrain: None,
    };
    let source = kind.source(tileset);
    let mut store = test.store();
    let mut render_source = crate::tests::create_render_source(&source, &mut store);
    render_source.update(&mut store, source.clone(), &kind.layers(), true, true, &parameters);
    requested.lock().clone()
}

/// The level of detail options decide how many tiles a 256 pixel still
/// image over the equator requests from a vector source of zooms 0 to 18:
/// the zoom shift moves the cover's zoom, and past the pitch threshold, in
/// degrees, the radius and scale decide how far from the camera the cover
/// keeps its zoom.
#[test]
fn the_level_of_detail_options_pick_the_tiles_a_source_requests() {
    struct Lod {
        min_radius: f64,
        scale: f64,
        pitch_threshold: f64,
        zoom_shift: f64,
    }
    const DEFAULT: Lod = Lod { min_radius: 3.0, scale: 1.0, pitch_threshold: 60.0, zoom_shift: 0.0 };
    // A threshold below any pitch: the levels of detail apply to a view
    // from straight above too.
    const ANY_PITCH: f64 = -1.0;
    let cases = [
        ("a threshold past any pitch", 10.0, 0.0, Lod { pitch_threshold: 180.0, ..DEFAULT }, 4),
        ("a shift of four zooms in", 12.0, 0.0, Lod { zoom_shift: 4.0, ..DEFAULT }, 100),
        ("a shift of four zooms out", 12.0, 0.0, Lod { zoom_shift: -4.0, ..DEFAULT }, 4),
        (
            "a pitch below the threshold",
            10.0,
            44.0,
            Lod { min_radius: 1.0, scale: 1.0, pitch_threshold: 45.0, zoom_shift: 4.0 },
            142,
        ),
        (
            "a pitch past the threshold",
            10.0,
            46.0,
            Lod { min_radius: 1.0, scale: 1.0, pitch_threshold: 45.0, zoom_shift: 4.0 },
            40,
        ),
        ("a scale", 0.0, 0.0, Lod { min_radius: 1.0, scale: 0.4, pitch_threshold: ANY_PITCH, zoom_shift: 5.0 }, 132),
        ("a radius", 0.0, 0.0, Lod { min_radius: 5.0, scale: 1.0, pitch_threshold: ANY_PITCH, zoom_shift: 5.0 }, 192),
    ];
    for (name, zoom, pitch, lod, tiles) in cases {
        let tile = |settings: &mut TileSettings| {
            settings.prefetch_zoom_delta = 0;
            settings.lod_min_radius = lod.min_radius;
            settings.lod_scale = lod.scale;
            settings.lod_pitch_threshold = lod.pitch_threshold;
            settings.lod_zoom_shift = lod.zoom_shift;
        };
        let camera = CameraOptions { zoom: Some(zoom), pitch: Some(pitch), ..CameraOptions::default() };
        let update = map_update(MapMode::Static, 256, "mercator", tile, &camera);
        let tileset = PartialTileset { max_zoom: Some(18), ..tiles_tileset() };
        assert_eq!(tiles, requested(&update, Tiled::Vector, tileset).len(), "{name}");
    }
}

/// A source requests the tiles of its view's zoom and, with a prefetch zoom
/// delta, four by default, a tile that many zooms coarser, no coarser than
/// its tileset's minzoom, on a flat map as on the globe.
#[test]
fn the_prefetch_zoom_delta_requests_a_coarser_zoom_down_to_the_minzoom() {
    let cases = [
        ("mercator", 0, Some(0), [8].as_slice()),
        ("mercator", 0, None, &[4, 8]),
        ("mercator", 0, Some(5), &[3, 8]),
        ("mercator", 2, Some(20), &[2, 8]),
        ("vertical-perspective", 0, None, &[4, 8]),
    ];
    for (projection, min_zoom, delta, zooms) in cases {
        let tile = |settings: &mut TileSettings| {
            if let Some(delta) = delta {
                settings.prefetch_zoom_delta = delta;
            }
        };
        let center = mln_style::geo::LatLng::new(40.7, -74.0).unwrap();
        let camera = CameraOptions { center: Some(center), zoom: Some(8.0), ..CameraOptions::default() };
        let update = map_update(MapMode::Continuous, 512, projection, tile, &camera);
        let tileset = PartialTileset { min_zoom: Some(min_zoom), ..tiles_tileset() };
        let requested: BTreeSet<i8> = requested(&update, Tiled::Vector, tileset).iter().map(|&(z, ..)| z).collect();
        assert_eq!(
            BTreeSet::from_iter(zooms.iter().copied()),
            requested,
            "{projection}, minzoom {min_zoom}, delta {delta:?}"
        );
    }
}

/// A tile mode map draws in the registered projection its style names, and
/// a view centered on a tile of that projection's grid at its zoom requests
/// that one tile, though its neighbors touch the view's edges.
#[test]
fn tile_mode_requests_one_tile_of_the_registered_projections_grid() {
    // The identity's tile 1/1/0 spans lng 0 to 90 and lat 0 to 90.
    let center = mln_style::geo::LatLng::new(45.0, 45.0).unwrap();
    let camera = CameraOptions { center: Some(center), zoom: Some(1.0), ..CameraOptions::default() };
    let update = map_update(MapMode::Tile, 512, "identity", |_| {}, &camera);
    assert_eq!("identity", update.view.world().name());
    assert_eq!(vec![(1, 1, 0)], requested(&update, Tiled::Raster, tiles_tileset()));
}
