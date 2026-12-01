// The world copies and tiles an image source draws in, and where its
// corners land.

use approx::assert_abs_diff_eq;
use mln_style::crs::WorldMapping;
use mln_style::geo::LatLng;
use mln_style::size::Size;
use mln_style::sources::image_source;

use super::{SourceTest, edited};
use crate::camera::ViewProjection;
use crate::map::MapMode;
use crate::render::paint_parameters::TransformParameters;
use crate::render::tile::TileContent;
use crate::source::render_image_source::RenderImageSource;
use crate::source::render_source::{RenderSource, RenderTileParameters};
use crate::tests::types::image::set_image;

/// A flat map `width` pixels wide and 256 high at `zoom`, centered at the
/// equator and `lng`.
fn image_view(width: u32, zoom: f64, lng: f64) -> SourceTest {
    let mut test = SourceTest::new();
    test.transform.resize(Size::new(width, 256)).unwrap();
    test.look_at(LatLng::new(0.0, lng).unwrap(), zoom);
    test
}

/// A view of zoom 0 in `world`, centered at lng/lat 0, 0.
fn view_in(world: WorldMapping) -> SourceTest {
    let mut test = SourceTest::new();
    test.transform.set_projection(ViewProjection::Registered(world));
    test.look_at(LatLng::default(), 0.0);
    test
}

/// An image source with an image on `corners`, `[lng, lat]` from the top
/// left clockwise, updated for `test`'s view.
fn image_on(test: &SourceTest, corners: [[f64; 2]; 4]) -> RenderImageSource {
    let corners = corners.map(|[lng, lat]| LatLng::new(lat, lng).unwrap());
    let image = mln_style::bitmap::PremultipliedImage::from_vec(Size::new(1, 1), vec![255, 0, 0, 255]);
    let source = edited(&image_source("image", corners), set_image("image", image));
    let mut store = test.store();
    let mut render_source = RenderImageSource::new(source.clone(), crate::tests::image_of(&source));
    render_source.update(&mut store, source, &[], true, false, &test.parameters(MapMode::Static, None));
    let transform = TransformParameters::new(test.transform.state().view());
    render_source.update_render_tiles(&mut store, &RenderTileParameters { transform: &transform, sort_by_y: false });
    render_source
}

/// An image source with an image from `west` to `east` and from 10° north
/// to 10° south, updated for `test`'s view.
fn image_between(test: &SourceTest, west: f64, east: f64) -> RenderImageSource {
    image_on(test, [[west, 10.0], [east, 10.0], [east, -10.0], [west, -10.0]])
}

/// An image draws in each world copy of it that the view sees, with wraps in
/// range however far it is from the view's world. The only copy the view
/// doesn't see that it may draw in is the image's own.
#[test]
fn an_image_draws_in_each_world_copy_the_view_sees() {
    let worlds = 32768.0 * 360.0;
    // Each row gives the copies the view sees, and the image's own copy.
    let cases = [
        // A view of zoom 0 480 px wide sees from -168.75° to 168.75°: both
        // ends of an image from 150° to 200°, the east one in the world copy
        // west of the image's own, through the one root tile.
        (480, 0.0, 0.0, (150.0, 200.0), vec![-1, 0], 0),
        // An image wider than the world, in its own copy and those a world
        // east and west of it.
        (480, 0.0, 0.0, (-200.0, 200.0), vec![-1, 0, 1], 0),
        // A view of three world copies: one in each world, and the east end
        // of the westernmost.
        (3 * 512, 0.0, 0.0, (150.0, 200.0), vec![-2, -1, 0, 1], 0),
        // A view from about 3.75° to 26.25° sees an image from 370° to 380°
        // in its own world.
        (256, 3.0, 15.0, (370.0, 380.0), vec![0], 1),
        // The same view sees an image 32768 worlds west of it, the farthest
        // a wrap reaches, in its own world too.
        (256, 3.0, 15.0, (10.0 - worlds, 20.0 - worlds), vec![0], -32768),
    ];
    for (width, zoom, lng, (west, east), seen, own) in cases {
        let test = image_view(width, zoom, lng);
        let drawn: Vec<i16> = image_between(&test, west, east).render_tiles().iter().map(|tile| tile.id.wrap).collect();
        let view = format!("{west}° to {east}° in a view {width} px wide at zoom {zoom} over {lng}°");
        for wrap in &seen {
            assert!(drawn.contains(wrap), "{view}: copy {wrap} isn't drawn in {drawn:?}");
        }
        for wrap in &drawn {
            assert!(seen.contains(wrap) || *wrap == own, "{view}: copy {wrap} is drawn out of view");
        }
    }
}

/// Where the corners of `render_source`'s image land in the world square,
/// from the top left clockwise, and how far a corner's rounding to its
/// tile's units can move it.
fn image_corners_in_world(test: &SourceTest, render_source: &RenderImageSource) -> ([[f64; 2]; 4], f64) {
    let tile = render_source.render_tiles().first().expect("a tile the image draws in").id;
    let store = test.store();
    let mut contents = Vec::new();
    render_source.tile_contents(&store, &mut contents);
    let Some(Some(TileContent::Image(image))) = contents.first() else {
        panic!("an image source's tile");
    };
    let tiles = 2.0f64.powi(i32::from(tile.canonical.z));
    let extent = f64::from(mln_style::constants::EXTENT);
    let place = |x: f32, y: f32| {
        [
            (f64::from(tile.wrap) * tiles + f64::from(tile.canonical.x) + f64::from(x) / extent) / tiles,
            (f64::from(tile.canonical.y) + f64::from(y) / extent) / tiles,
        ]
    };
    let [top_left_x, top_left_y, top_right_x, top_right_y] = image.quad.coords_top;
    let [bottom_left_x, bottom_left_y, bottom_right_x, bottom_right_y] = image.quad.coords_bottom;
    let corners = [
        place(top_left_x, top_left_y),
        place(top_right_x, top_right_y),
        place(bottom_right_x, bottom_right_y),
        place(bottom_left_x, bottom_left_y),
    ];
    (corners, 0.5 / (extent * tiles))
}

/// An image's corners land where the map's projection puts them: lat 60 to
/// 30 is a sixth to a third of the way down the identity's world square,
/// and 0.29 to 0.41 of the way down Mercator's.
#[test]
fn an_images_corners_land_where_the_maps_projection_puts_them() {
    let corners = [[0.0, 60.0], [45.0, 60.0], [45.0, 30.0], [0.0, 30.0]];
    let mercator = WorldMapping::default();
    let in_mercator =
        corners.map(|[lng, lat]| mercator.world_from_lat_lng(&LatLng::new(lat, lng).unwrap())).map(|p| [p.x, p.y]);
    let in_identity = [[0.5, 1.0 / 6.0], [0.75, 1.0 / 6.0], [0.75, 1.0 / 3.0], [0.5, 1.0 / 3.0]];
    for (world, expected) in [(mercator.clone(), in_mercator), (crate::tests::crs::identity(), in_identity)] {
        let test = view_in(world.clone());
        let (placed, tolerance) = image_corners_in_world(&test, &image_on(&test, corners));
        for (place, expected) in placed.iter().zip(expected) {
            for axis in 0..2 {
                assert_abs_diff_eq!(place[axis], expected[axis], epsilon = tolerance);
            }
        }
    }
}

/// An image outside a registered projection's world square draws nowhere.
#[test]
fn an_image_outside_a_registered_projections_square_draws_nowhere() {
    // The identity's square spans lng -90 to 90.
    let test = view_in(crate::tests::crs::identity());
    assert!(image_between(&test, 100.0, 120.0).render_tiles().is_empty());
    assert_eq!(image_between(&test, 60.0, 80.0).render_tiles().len(), 1);
}

/// An image source that draws nowhere holds no frame back: the style tracks
/// its image's own load.
#[test]
fn an_image_out_of_view_is_loaded() {
    let test = image_view(256, 3.0, 15.0);
    let out_of_view = image_between(&test, 100.0, 110.0);
    assert!(out_of_view.render_tiles().is_empty());
    assert!(out_of_view.is_loaded(&test.store()));
}
