// A frame whose symbols wait for a placement that isn't due yet asks for no
// update, and the runtime repaints the map once the placement is due.

use mln_engine::camera::{CameraOptions, CameraUpdate};
use mln_runtime::{DemandMode, FrameDisposition};
use mln_style::bitmap::PremultipliedImage;
use mln_style::geo::LatLng;
use mln_style::size::Size;

use crate::display::Display;
use crate::support::still::StillOptions;
use crate::support::wait;

/// An icon at the center, which shows at once: the style's transitions take
/// no time, so a placement starts no fade, though placements still wait out
/// the default period between them.
const STYLE: &str = r#"{"version":8,"transition":{"duration":0},"sources":{"points":{"type":"geojson","data":{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}}},"layers":[{"id":"points","type":"symbol","source":"points","layout":{"icon-image":"marker"}}]}"#;

#[test]
fn the_runtime_repaints_a_map_whose_symbols_wait_for_a_placement() {
    let display = Display::new(StillOptions { size: Size::new(64, 64), ..StillOptions::default() });
    display.load_json(STYLE);
    let marker = PremultipliedImage::from_vec(Size::new(16, 16), vec![255; 16 * 16 * 4]);
    let marker =
        mln_style::image::StyleImage::new("marker".to_owned(), marker, 1.0, false, vec![], vec![], None, None, None);
    wait(display.map.set_style_image(marker.unwrap()));
    display.settle();
    let move_to = |longitude| {
        let center = LatLng::new(0.0, longitude).unwrap();
        wait(display.map.update_camera(CameraUpdate {
            camera: CameraOptions { center: Some(center), ..Default::default() },
            ..CameraUpdate::default()
        }));
    };

    // The first move's frame places the symbols at the held time, or waits
    // for a placement already, so the second move, at the same time, waits.
    move_to(0.001);
    display.frame(DemandMode::WaitForUpdate);
    move_to(0.002);
    let (moved, _) = display.frame(DemandMode::WaitForUpdate);
    assert!(moved.needs_repaint, "a camera move whose symbols wait for a placement: {moved:?}");

    // Nothing else changes the map: once the clock runs, the runtime's
    // repaint draws the placement.
    display.release_clock();
    let (placed, _) = display.frame(DemandMode::WaitForUpdate);
    assert_eq!(placed.disposition, FrameDisposition::Rendered);
    assert!(placed.map_update_generation > moved.map_update_generation);
    assert!(!placed.needs_repaint);
}
