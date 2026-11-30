//! Image sources: where they draw, and those without an image yet.

use approx::assert_abs_diff_eq;
use mln_engine::camera::CameraOptions;
use mln_engine::storage::Kind;
use mln_runtime::RuntimeEventKind;
use mln_style::bitmap::PremultipliedImage;
use mln_style::size::Size;

use crate::support::still::{StillMap, center_pixel, file_response, ll, serve};
use crate::support::{EMPTY_STYLE, wait};

fn add_raster_layer(map: &StillMap, id: &str, source: &str) {
    let layer = format!(r#"{{"id": "{id}", "type": "raster", "source": "{source}"}}"#);
    wait(map.map.add_style_layer_json(layer, None));
}

/// A raster layer draws over an image source at the edges of what it can
/// show: corners that are all one point, corners wholly beyond the latitudes
/// Web Mercator shows, whose tile cover is empty, and the globe zoomed out
/// below zoom 0.
#[test]
fn an_image_source_draws_at_the_edges_of_what_it_shows() {
    let one_point = [ll(0.0, 0.0); 4];
    let beyond_mercator = [ll(88.0, -10.0), ll(88.0, 10.0), ll(86.0, 10.0), ll(86.0, -10.0)];
    let near_the_pole = [ll(60.0, -10.0), ll(60.0, 10.0), ll(50.0, 10.0), ll(50.0, -10.0)];
    for (corners, globe) in [(one_point, false), (beyond_mercator, false), (near_the_pole, true)] {
        let map = StillMap::still();
        map.load_json(EMPTY_STYLE);
        if globe {
            wait(map.map.set_style_root_property("projection", r#"{"type": "vertical-perspective"}"#));
        }
        wait(map.map.add_image_source("image", corners, PremultipliedImage::new(Size::new(4, 4))));
        add_raster_layer(&map, "raster", "image");
        if globe {
            // The camera takes the style's projection at the map's next
            // update: on the globe, a zoom below 0 stays.
            map.render();
            map.jump(CameraOptions { center: Some(ll(80.0, 0.0)), zoom: Some(-1.5), ..Default::default() });
            let camera = CameraOptions::from(wait(map.map.camera()).camera);
            assert_abs_diff_eq!(-1.5, camera.zoom.unwrap(), epsilon = 1e-9);
        }
        assert_eq!(256, map.render().size.width, "{corners:?}");
    }
}

/// An image source without a url starts empty: it requests nothing and draws
/// nothing until it gets an image or a url.
#[test]
fn an_image_source_without_a_url_draws_once_it_has_an_image() {
    let map = StillMap::still();
    let requests = serve(&map.runtime, |_| file_response("test/fixtures/image/no_profile.png"));
    map.load_json(
        r#"{
      "version": 8,
      "sources": {
        "image": {"type": "image", "coordinates": [[-180, 80], [180, 80], [180, -80], [-180, -80]]}
      },
      "layers": [{"id": "image", "type": "raster", "source": "image"}]
    }"#,
    );
    assert!(wait(map.map.style_source("image")).is_some());

    assert_eq!(center_pixel(&map.render()), [0, 0, 0, 0]);
    assert_eq!(requests.len(), 0);

    let red = PremultipliedImage::from_vec(Size::new(1, 1), vec![255, 0, 0, 255]);
    wait(map.map.set_image_source_image("image", red));
    assert_eq!(center_pixel(&map.render()), [255, 0, 0, 255]);

    wait(map.map.set_image_source_url("image", "fixture://image.png"));
    // A still image waits for the image it draws.
    map.render();
    assert_eq!(requests.len(), 1, "{:?}", requests.all());
    assert_eq!(requests.urls(Kind::Image), ["fixture://image.png"]);
    let errors: Vec<_> = map
        .events
        .events()
        .into_iter()
        .filter(|event| matches!(&event.kind, RuntimeEventKind::Map(event) if format!("{event:?}").contains("Error")))
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}
