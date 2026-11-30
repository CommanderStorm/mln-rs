// On a globe, a source keeps its first zoom level loaded to stand in for
// the tiles of a far side the view turns to before they load.

use std::sync::atomic::Ordering;

use mln_style::size::Size;
use mln_style::tile_id::CanonicalTileID;
use mln_style::types::ProjectionDefinition;

use super::Frames;
use crate::tile::OverscaledTileID;

/// A globe turned to its far side before any tile there has loaded draws the
/// source's first level in their place, for a first level of one tile or of
/// four.
#[test]
fn globe_far_side_falls_back_to_the_first_level() {
    for (size, min_zoom, zoom) in [(Size::new(1920, 1080), 0, 5.0), (Size::new(512, 512), 1, 3.0)] {
        let mut frames = Frames::new("vertical-perspective", size, min_zoom);
        frames.prefetch_zoom_delta = 4;
        frames.load(60.0, zoom);
        assert_eq!(1 << (2 * min_zoom), frames.tiles_at(min_zoom).len(), "the whole first level {min_zoom} is loaded");
        assert!(
            frames.pyramid().rendered().all(|rendered| rendered.id.canonical.z > min_zoom),
            "the loaded view draws none of level {min_zoom}"
        );

        frames.update(240.0, zoom);
        let loading = frames.pyramid().cover().filter(|tile| !tile.is_renderable()).count();
        assert!(loading > 0, "the far side has tiles to load");
        assert_eq!(Vec::<OverscaledTileID>::new(), frames.bare_tiles());
        assert!(frames.pyramid().rendered().any(|rendered| rendered.id.canonical.z == min_zoom));
    }
}

/// The tiles past the antimeridian have another wrap than the zoom-0 tile,
/// which stands in for them all the same, and is drawn once.
#[test]
fn globe_fallback_crosses_the_antimeridian() {
    let mut frames = Frames::new("vertical-perspective", Size::new(512, 512), 0);
    frames.load(90.0, 2.0);
    assert!(frames.pyramid().rendered().all(|rendered| rendered.id.canonical.z == 2));

    frames.update(150.0, 2.0);
    let wraps = |renderable: bool| -> Vec<i16> {
        let mut wraps: Vec<i16> = frames
            .pyramid()
            .cover()
            .filter(|tile| tile.id.canonical.z == 2 && tile.is_renderable() == renderable)
            .map(|tile| tile.id.wrap)
            .collect();
        wraps.dedup();
        wraps
    };
    assert_eq!((vec![0], vec![1]), (wraps(true), wraps(false)));
    assert_eq!(Vec::<OverscaledTileID>::new(), frames.bare_tiles());
    assert_eq!(1, frames.pyramid().rendered().filter(|rendered| rendered.id.canonical.z == 0).count());
}

/// While the globe blends into Mercator, a tile's flat half is placed by its
/// wrap, so the tiles past the antimeridian don't take the zoom-0 tile of
/// the other wrap.
#[test]
fn globe_fallback_keeps_to_its_wrap_while_blending_into_mercator() {
    let mut frames = Frames::new("vertical-perspective", Size::new(512, 512), 0);
    frames
        .test
        .transform
        .set_projection(ProjectionDefinition::between_names("vertical-perspective", "mercator", 0.5).into());
    frames.load(90.0, 2.0);
    assert_eq!(1, frames.tiles_at(0).len());

    frames.update(150.0, 2.0);
    let bare = frames.bare_tiles();
    assert_ne!(Vec::<OverscaledTileID>::new(), bare);
    assert!(bare.iter().all(|id| id.wrap == 1 && id.canonical.z == 2));
    assert_eq!(0, frames.pyramid().rendered().filter(|rendered| rendered.id.canonical.z == 0).count());
}

/// The first level costs a source that starts at zoom 1 the tiles of it that
/// the view doesn't show, and a Mercator map nothing.
#[test]
fn globe_first_level_requests() {
    let mut globe = Frames::new("vertical-perspective", Size::new(512, 512), 1);
    globe.load(60.0, 3.0);
    let mut mercator = Frames::new("mercator", Size::new(512, 512), 1);
    mercator.load(60.0, 3.0);
    assert_eq!(Vec::<CanonicalTileID>::new(), mercator.tiles_at(1));
    assert_eq!(4, globe.tiles_at(1).len());
    let view = globe.pyramid().cover().count() - 4;
    assert_eq!(view + 4, globe.requests.load(Ordering::SeqCst));
}

/// The first level goes once the planet's radius passes twice the
/// viewport's side, and on a flat map, and comes back as the globe shrinks
/// again.
#[test]
fn globe_first_level_is_released() {
    let mut frames = Frames::new("vertical-perspective", Size::new(512, 512), 1);
    frames.load(60.0, 3.0);
    assert_eq!(4, frames.tiles_at(1).len());

    // The planet's radius passes twice the viewport's side between these.
    frames.update(60.0, 3.6);
    assert_eq!(4, frames.tiles_at(1).len());
    frames.update(60.0, 3.7);
    assert_eq!(Vec::<CanonicalTileID>::new(), frames.tiles_at(1));

    frames.update(60.0, 3.0);
    assert_eq!(4, frames.tiles_at(1).len());
    frames.test.transform.set_projection(ProjectionDefinition::from_name("mercator").into());
    frames.update(60.0, 3.0);
    assert_eq!(Vec::<CanonicalTileID>::new(), frames.tiles_at(1));
}

/// The globe is larger away from the equator at the same zoom, so the first
/// level is let go of at a lower zoom there.
#[test]
fn globe_first_level_is_released_sooner_away_from_the_equator() {
    let mut frames = Frames::new("vertical-perspective", Size::new(512, 512), 1);
    frames.latitude = 60.0;
    frames.load(60.0, 2.6);
    assert_eq!(4, frames.tiles_at(1).len());

    // At 60 degrees the planet is twice its size at the equator: its radius
    // passes twice the viewport's side a zoom lower.
    frames.update(60.0, 2.7);
    assert_eq!(Vec::<CanonicalTileID>::new(), frames.tiles_at(1));
}

/// A first level of sixteen tiles is not kept, nor one that the search for a
/// loaded parent would not reach.
#[test]
fn globe_first_level_is_not_kept_where_it_is_large_or_out_of_reach() {
    let mut large = Frames::new("vertical-perspective", Size::new(512, 512), 2);
    large.load(60.0, 3.0);
    assert_eq!(Vec::<CanonicalTileID>::new(), large.tiles_at(2));

    let mut out_of_reach = Frames::new("vertical-perspective", Size::new(512, 512), 1);
    out_of_reach.set_max_overscale_factor(Some(1));
    out_of_reach.load(60.0, 3.0);
    assert_eq!(Vec::<CanonicalTileID>::new(), out_of_reach.tiles_at(1));
    out_of_reach.set_max_overscale_factor(Some(2));
    out_of_reach.load(60.0, 3.0);
    assert_eq!(4, out_of_reach.tiles_at(1).len());
}
