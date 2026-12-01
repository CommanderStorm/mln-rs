// How long a source keeps the tiles the view leaves, what they show when
// they come back, and how raster tiles fade between zoom levels.

use std::time::Duration;

use mln_style::size::Size;
use mln_style::tile_id::CanonicalTileID;

use super::{Frames, Tiled};
use crate::storage::Response;
use crate::storage::chrono::Timestamp;
use crate::tile_store::tile::{Tile, TileLoadOrder};

/// How many tiles `frames`' source caches, each checked to wait behind the
/// view's: its jobs and its request.
fn cached_unwanted(frames: &Frames) -> usize {
    let unwanted = TileLoadOrder::UNWANTED;
    let cached: Vec<_> = frames.pyramid().slots().filter(|slot| slot.place().is_cached()).collect();
    for slot in &cached {
        assert_eq!(slot.place().order(), unwanted, "tile {}'s jobs", slot.tile.id);
        let request = &crate::tests::tileset_tile(&slot.tile).resource.order;
        assert_eq!(request.get(), unwanted.value(), "tile {}'s request", slot.tile.id);
    }
    cached.len()
}

/// Pans to `longitude` at `zoom` for as long as the tiles the view leaves
/// are held for their symbols' fade, so that they go to the cache.
fn pan_away(frames: &mut Frames, longitude: f64, zoom: f64) {
    for _ in 0..3 {
        frames.update(longitude, zoom);
        frames.placement_commits += 1;
    }
}

/// A tile that enters the cache, whether the view left it or the source's
/// layers were hidden, waits behind the view's tiles: its jobs, and its
/// request should it revalidate.
#[test]
fn cached_tiles_wait_behind_the_view() {
    let mut panned = Frames::new("mercator", Size::new(512, 512), 0);
    panned.load(0.0, 3.0);
    assert_eq!(0, cached_unwanted(&panned));
    pan_away(&mut panned, 120.0, 3.0);
    assert!(cached_unwanted(&panned) > 0, "the tiles the view left");

    let mut hidden = Frames::new("mercator", Size::new(512, 512), 0);
    hidden.load(0.0, 3.0);
    let cover = hidden.pyramid().cover().count();
    hidden.update_rendering(false);
    assert_eq!(0, hidden.pyramid().cover().count());
    assert_eq!(cover, cached_unwanted(&hidden), "the hidden source's tiles");
}

/// Data that hasn't expired, stale data that may show while it revalidates,
/// and stale data that must revalidate first: whether a tile with it may
/// show it again.
const CACHING_RULES: [(i64, bool, bool); 3] = [(i64::MAX, false, true), (0, false, true), (0, true, false)];

/// An empty answer whose data expires at `expires` seconds and must
/// revalidate once stale if `must_revalidate`.
fn answer_expiring(frames: &Frames, expires: i64, must_revalidate: bool) {
    let mut response = Response { no_content: true, ..Response::new() };
    response.caching.expires = Some(Timestamp::from_secs(expires));
    response.caching.must_revalidate = must_revalidate;
    frames.answer_with(response);
}

/// A tile that comes back from the cache shows its data while it
/// revalidates if caching rules allow it; a tile whose stale data must
/// revalidate goes, and loads anew.
#[test]
fn a_cached_tile_shows_its_data_only_while_caching_rules_allow() {
    for (expires, must_revalidate, reused) in CACHING_RULES {
        let mut frames = Frames::new("mercator", Size::new(512, 512), 0);
        answer_expiring(&frames, expires, must_revalidate);
        frames.load(0.0, 3.0);
        let shown: Vec<_> = frames.pyramid().cover().map(|tile| tile.id).collect();
        pan_away(&mut frames, 120.0, 3.0);
        assert!(cached_unwanted(&frames) > 0, "the tiles the view left");
        frames.update(0.0, 3.0);
        let pyramid = frames.pyramid();
        let renderable = shown.iter().all(|id| pyramid.tile(id).is_some_and(Tile::is_renderable));
        assert_eq!(reused, renderable, "data that expires at {expires}, must revalidate: {must_revalidate}");
    }
}

/// A tile that enters the view in another world copy starts from the cached
/// tile of the same place only if caching rules would let that tile come
/// back from the cache itself.
#[test]
fn a_world_copy_of_a_cached_tile_follows_its_caching_rules() {
    for (expires, must_revalidate, reused) in CACHING_RULES {
        let mut frames = Frames::new("mercator", Size::new(512, 512), 0);
        answer_expiring(&frames, expires, must_revalidate);
        // At zoom 2 the view is a quarter of the world wide: the west
        // quarter's tiles go to the cache when the view moves east.
        frames.load(-120.0, 2.0);
        pan_away(&mut frames, 50.0, 2.0);
        let west_cached = frames.pyramid().slots().any(|slot| {
            let id = slot.tile.id;
            slot.place().is_cached() && id.canonical.x == 0 && id.wrap == 0
        });
        assert!(west_cached, "the west tiles");
        // Across the antimeridian, the west quarter of the next world copy.
        frames.update(170.0, 2.0);
        let pyramid = frames.pyramid();
        let copies: Vec<_> = pyramid.cover().filter(|tile| tile.id.wrap == 1 && tile.id.canonical.z == 2).collect();
        assert!(!copies.is_empty(), "the view's tiles in the next world copy");
        let renderable = copies.iter().all(|tile| tile.is_renderable());
        assert_eq!(reused, renderable, "data that expires at {expires}, must revalidate: {must_revalidate}");
    }
}

/// A tile the view leaves is held for its symbols' fade from the update that
/// leaves it until two placements have committed since, however many
/// updates come in between, and the next update drops it.
#[test]
fn a_tile_the_view_leaves_is_held_for_two_placements() {
    let mut frames = Frames::new("mercator", Size::new(512, 512), 0);
    frames.placement_commits = 5;
    frames.load(0.0, 3.0);
    assert!(!frames.store.has_fading_tiles());
    frames.update(120.0, 3.0);
    assert!(frames.store.has_fading_tiles(), "held from the update that leaves it");
    frames.update(120.0, 3.0);
    assert!(frames.store.has_fading_tiles(), "held while no placement commits");
    frames.placement_commits += 1;
    frames.update(120.0, 3.0);
    assert!(frames.store.has_fading_tiles(), "held after one placement");
    frames.placement_commits += 1;
    frames.update(120.0, 3.0);
    assert!(!frames.store.has_fading_tiles(), "dropped after two");
}

/// A raster tile fades in for its layers' fade duration from the update
/// that first shows it: from its nearest loaded parent, which stays in the
/// cover until the fade ends, or from nothing.
#[test]
fn a_raster_tile_fades_in_from_its_loaded_parent() {
    let mut frames = Frames::of(Tiled::Raster, "mercator", Size::new(512, 512), 0);
    let start = crate::tests::start_time();
    frames.time = Some(start);
    frames.load(0.0, 2.0);
    let parents = frames.tiles_at(2);
    assert_eq!(4, parents.len(), "the view's tiles at zoom 2");
    for tile in frames.pyramid().rendered() {
        let fade = tile.fade.expect("a tile that just showed fades");
        assert!(fade.fade_in && fade.parent.is_none(), "{}: {fade:?}, with no parent loaded", tile.tile.id);
    }
    frames.time = Some(start + Duration::from_secs(1));
    frames.update(0.0, 2.0);
    assert!(!frames.store.has_tile_fades(), "faded in");

    let zoomed = start + Duration::from_secs(2);
    frames.time = Some(zoomed);
    frames.load(0.0, 3.0);
    let fades = |frames: &Frames| -> Vec<_> {
        frames.pyramid().rendered().map(|tile| (tile.tile.id, tile.fade.expect("a fading tile"))).collect()
    };
    for (id, fade) in fades(&frames) {
        assert_eq!(3, id.canonical.z);
        assert!(fade.fade_in, "{id}");
        assert_eq!(Duration::ZERO, fade.elapsed, "{id}");
        assert!(fade.parent.is_some_and(|parent| id.is_child_of(&parent)), "{id} fades from {:?}", fade.parent);
    }

    frames.time = Some(zoomed + Duration::from_millis(100));
    frames.update(0.0, 3.0);
    assert!(fades(&frames).iter().all(|(_, fade)| fade.elapsed == Duration::from_millis(100)));
    assert_eq!(parents, frames.tiles_at(2), "the parents stay while their children fade in");

    frames.time = Some(zoomed + Duration::from_millis(300));
    frames.update(0.0, 3.0);
    assert!(!frames.store.has_tile_fades(), "faded in");
    assert_eq!(Vec::<CanonicalTileID>::new(), frames.tiles_at(2), "the parents leave the cover");
}

/// Zoomed back out to tiles that have faded in before, the raster tiles
/// rendered meanwhile fade out to them again as they fade back in.
#[test]
fn zooming_back_out_fades_to_the_parents_again() {
    let mut frames = Frames::of(Tiled::Raster, "mercator", Size::new(512, 512), 0);
    let start = crate::tests::start_time();
    frames.time = Some(start);
    frames.load(0.0, 2.0);
    frames.time = Some(start + Duration::from_secs(1));
    frames.load(0.0, 3.0);
    frames.time = Some(start + Duration::from_secs(2));
    frames.update(0.0, 3.0);
    assert!(!frames.store.has_tile_fades(), "faded in");

    frames.time = Some(start + Duration::from_secs(3));
    frames.load(0.0, 2.0);
    for tile in frames.pyramid().rendered() {
        let fade = tile.fade.unwrap_or_else(|| panic!("{} snapped", tile.tile.id));
        assert_eq!(tile.tile.id.canonical.z == 2, fade.fade_in, "{}: {fade:?}", tile.tile.id);
    }
}
