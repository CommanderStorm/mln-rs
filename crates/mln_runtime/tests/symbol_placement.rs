//! Symbol placement in a continuous map: it runs again when something it
//! places from changes, and only then, and the symbols it hides fade out,
//! draw nothing once hidden, and draw again once it shows them.

use std::time::Duration;

use geojson::GeoJson;
use mln_engine::RenderMode;
use mln_engine::camera::CameraOptions;
use mln_engine::map::RenderFrameStatus;
use mln_runtime::{DemandMode, FeatureStateSelector, Map};
use mln_style::bitmap::PremultipliedImage;
use mln_style::feature::{FeatureState, Identifier, Value};
use mln_style::geo::LatLng;
use mln_style::size::Size;
use serde_json::json;

use crate::display::{Display, is_idle};
use crate::support::still::StillOptions;
use crate::support::wait;

/// A white icon 16 pixels a side.
fn marker() -> mln_style::image::StyleImage {
    let image = PremultipliedImage::from_vec(Size::new(16, 16), vec![255; 16 * 16 * 4]);
    mln_style::image::StyleImage::new("marker".to_owned(), image, 1.0, false, Vec::new(), Vec::new(), None, None, None)
        .expect("a style image")
}

fn lat_lng(latitude: f64, longitude: f64) -> LatLng {
    LatLng::new(latitude, longitude).expect("a coordinate")
}

// MARK: - Collisions

/// A continuous 256 by 256 map of `count` icons `spacing` degrees of
/// longitude apart from (5, 5), each with its own sort key, centered on
/// (5, 5) at zoom 4.
fn colliding_icons(count: usize, spacing: f64) -> Display {
    let map = Display::new(StillOptions::default());
    let features: Vec<_> = (0..count)
        .map(|i| {
            json!({
                "type": "Feature",
                "properties": {"rank": i},
                "geometry": {"type": "Point", "coordinates": [5.0 + i as f64 * spacing, 5.0]},
            })
        })
        .collect();
    let style = json!({
        "version": 8,
        "sources": {
            "points": {"type": "geojson", "maxzoom": 0, "data": {"type": "FeatureCollection", "features": features}},
        },
        "layers": [{
            "id": "symbols",
            "type": "symbol",
            "source": "points",
            "layout": {"symbol-sort-key": ["get", "rank"], "icon-image": "marker"},
        }],
    });
    map.load_json(&style.to_string());
    wait(map.map.set_style_image(marker()));
    map.jump(CameraOptions { center: Some(lat_lng(5.0, 5.0)), zoom: Some(4.0), ..CameraOptions::default() });
    map
}

/// The number of draw calls of the frame of `status`.
fn draws(status: &RenderFrameStatus) -> i32 {
    status.rendering_stats.num_draw_calls
}

/// A symbol that a camera change makes collide fades out, and draws again
/// as it was once the change is undone.
#[test]
fn a_colliding_symbol_fades_out_and_reappears() {
    let map = colliding_icons(2, 0.5);
    map.jump(CameraOptions { center: Some(lat_lng(5.0, 5.25)), zoom: Some(4.9), ..CameraOptions::default() });

    let initial = map.settle();
    assert_eq!(draws(initial.last().expect("a frame")), 2, "initial");
    let initial_image = map.image();

    // A committed collision keeps the fading symbol's drawable enabled,
    // until the symbol has faded out.
    map.jump(CameraOptions { zoom: Some(4.1), ..CameraOptions::default() });
    let colliding = map.frames_until(
        map.event_count(),
        |events| events.iter().any(is_idle),
        |status| status.mode == RenderMode::Full && draws(status) == 1,
    );
    let hidden = colliding.last().filter(|status| status.mode == RenderMode::Full && draws(status) == 1);
    assert!(hidden.is_some(), "the map went idle with both symbols drawn");
    let fade_out = colliding.iter().any(|status| {
        status.mode == RenderMode::Full && status.placement_changed && status.needs_repaint && draws(status) == 2
    });
    assert!(fade_out, "the colliding symbol didn't fade out");

    map.jump(CameraOptions { zoom: Some(4.9), ..CameraOptions::default() });
    let reappeared = map.settle();
    assert_eq!(draws(reappeared.last().expect("a frame")), 2, "reappeared");
    assert!(map.image() == initial_image, "the reappeared frame differs from the initial one");
}

/// A layer whose every symbol another layer hides draws again once that
/// layer is hidden.
#[test]
fn a_fully_hidden_layer_can_reappear() {
    let map = colliding_icons(256, 0.0);
    map.settle();
    let initial = map.image();

    let blocker = json!({"id": "blocker", "type": "symbol", "source": "points", "layout": {"icon-image": "marker"}});
    wait(map.map.add_style_layer_json(blocker.to_string(), None));
    let hidden = map.settle();
    assert_eq!(draws(hidden.last().expect("a frame")), 1);
    assert!(map.image() == initial, "the blocker draws otherwise than the layer it hides");

    wait(map.map.set_style_layer_property("blocker", "visibility", r#""none""#));
    let visible = map.settle();
    assert_eq!(draws(visible.last().expect("a frame")), 1);
    assert!(map.image() == initial, "the layer draws otherwise once it shows again");
}

// MARK: - What placement reads

/// A `FeatureCollection` of points at `coordinates` (longitude, latitude),
/// with their indexes as their ids.
fn points(coordinates: &[(f64, f64)]) -> GeoJson {
    let features: Vec<_> = coordinates
        .iter()
        .enumerate()
        .map(|(id, (longitude, latitude))| {
            json!({
                "type": "Feature",
                "id": id,
                "properties": {},
                "geometry": {"type": "Point", "coordinates": [longitude, latitude]},
            })
        })
        .collect();
    serde_json::from_value(json!({"type": "FeatureCollection", "features": features})).expect("GeoJSON")
}

/// A continuous map of icons, from two sources, over circles from a third.
/// Paint properties don't transition, so only placement and its fades keep
/// the map drawing.
fn labels_and_vehicles() -> Display {
    let map = Display::new(StillOptions::default());
    let source = |coordinates: &[(f64, f64)]| json!({"type": "geojson", "data": serde_json::to_value(points(coordinates)).expect("JSON")});
    let style = json!({
        "version": 8,
        "transition": {"duration": 0},
        "sources": {
            "labels": source(&[(4.0, 5.0), (6.0, 5.0)]),
            "more-labels": source(&[(5.0, 4.0)]),
            "vehicles": source(&[(5.0, 6.0), (4.0, 4.0)]),
        },
        "layers": [
            {"id": "vehicles", "type": "circle", "source": "vehicles",
             "paint": {"circle-color": ["case", ["boolean", ["feature-state", "hover"], false], "red", "blue"]}},
            {"id": "labels", "type": "symbol", "source": "labels", "layout": {"icon-image": "marker"}},
            {"id": "more-labels", "type": "symbol", "source": "more-labels", "layout": {"icon-image": "marker"}},
        ],
    });
    map.load_json(&style.to_string());
    wait(map.map.set_style_image(marker()));
    map.jump(CameraOptions { center: Some(lat_lng(5.0, 5.0)), zoom: Some(4.0), ..CameraOptions::default() });
    map
}

/// Settles the map with every symbol at the end of its fade: until a frame
/// that it draws unasked, well after the last, places nothing and asks for
/// no frames. A change made next finds no placement to finish.
///
/// A map can go idle with a placement that stopped short of the end of its
/// fade: with the style's transitions off, a placement that shows symbols
/// whose tiles came after the last one leaves them unsettled, and asks for
/// no placement after it.
fn settle_placed(map: &Display) {
    map.settle();
    for _ in 0..100 {
        let before = map.event_count();
        map.advance(Duration::from_secs(1));
        let (_, status) = map.frame(DemandMode::Force);
        let status = status.expect("a forced frame renders");
        if !status.placement_changed && !status.needs_repaint {
            // The map reports `Idle` after the frame, through the runtime's
            // thread: wait for it, so that the frames after the next change
            // don't take it for the map going idle after that change.
            map.wait_for_event(before, |event| is_idle(event).then_some(()));
            return;
        }
        map.settle_since(before);
    }
    panic!("the map's placement didn't settle");
}

/// A change to a map, by name.
type Change = (&'static str, fn(&Map));

fn set_points(map: &Map, source_id: &str, coordinates: &[(f64, f64)]) {
    wait(map.set_geojson_source_data(source_id, serde_json::to_string(&points(coordinates)).expect("JSON")));
}

/// Changes that no symbol's placement reads.
fn changes_that_move_no_label() -> Vec<Change> {
    vec![
        ("new data for the circles", |map| set_points(map, "vehicles", &[(5.5, 6.0), (4.5, 4.0)])),
        ("a circle paint property", |map| {
            wait(map.set_style_layer_property("vehicles", "circle-radius", "8"));
        }),
        ("a symbol paint property placement doesn't read", |map| {
            wait(map.set_style_layer_property("labels", "icon-opacity", "0.5"));
        }),
        ("a circle's feature state", |map| {
            let mut state = FeatureState::new();
            state.insert("hover".into(), Value::Bool(true));
            wait(map.set_feature_state(&FeatureStateSelector::feature("vehicles", Identifier::Uint(0)), state));
        }),
    ]
}

/// Changes to what placement places from.
fn changes_to_placement_inputs() -> Vec<Change> {
    vec![
        ("the camera", |map| {
            let camera = CameraOptions { bearing: Some(30.0), ..CameraOptions::default() };
            let update = mln_engine::camera::CameraUpdate { camera, ..mln_engine::camera::CameraUpdate::default() };
            wait(map.update_camera(update));
        }),
        ("new data for the labels", |map| set_points(map, "labels", &[(4.5, 5.0), (6.0, 5.0)])),
        ("a symbol layer's icon-translate", |map| {
            wait(map.set_style_layer_property("labels", "icon-translate", "[10, 0]"));
        }),
        ("a symbol layer's visibility", |map| {
            wait(map.set_style_layer_property("more-labels", "visibility", r#""none""#));
        }),
        ("the symbol layers' order", |map| {
            wait(map.move_style_layer("more-labels", Some("labels".to_owned())));
        }),
    ]
}

#[test]
fn a_change_that_moves_no_label_asks_for_no_frames() {
    for (name, change) in changes_that_move_no_label() {
        let map = labels_and_vehicles();
        settle_placed(&map);
        change(&map.map);
        let frames = map.settle();
        assert!(!frames.iter().any(|status| status.placement_changed), "{name}: a placement ran");
        assert!(!frames.iter().any(|status| status.needs_repaint), "{name}: the map asked for frames");
    }
}

/// Draws each frame that `map` asks for until one places its symbols again.
/// The map can report that it went idle before the tiles that a change lays
/// out again reach its renderer, so this waits for the placement rather than
/// the idle.
#[track_caller]
fn place_again(map: &Display) {
    map.frames_until(map.event_count(), |_| false, |status| status.placement_changed);
}

#[test]
fn a_change_to_what_placement_reads_places_again() {
    for (name, change) in changes_to_placement_inputs() {
        // A case that never places again hangs until nextest ends the test,
        // which shows this output.
        eprintln!("case: {name}");
        let map = labels_and_vehicles();
        settle_placed(&map);
        change(&map.map);
        place_again(&map);
    }
}

/// The tiles of zoom 4 stay after the map shows zoom 5's, held while their
/// symbols fade out over the next two placements, which run although
/// nothing placement reads changes in between.
#[test]
fn tiles_held_for_their_fade_let_the_map_go_idle() {
    let map = labels_and_vehicles();
    settle_placed(&map);
    map.jump(CameraOptions { zoom: Some(5.0), ..CameraOptions::default() });
    let frames = map.settle();
    let placements = frames.iter().filter(|status| status.placement_changed).count();
    assert!(placements >= 2, "{placements} placements");
}

/// With no symbols to place, each frame commits the empty placement: the
/// tiles of zoom 4 are held for the two frames after the map shows zoom
/// 5's, and the map goes idle.
#[test]
fn tiles_held_with_no_symbols_to_place_let_the_map_go_idle() {
    let map = labels_and_vehicles();
    for layer in ["labels", "more-labels"] {
        wait(map.map.set_style_layer_property(layer, "visibility", r#""none""#));
    }
    map.settle();
    map.jump(CameraOptions { zoom: Some(5.0), ..CameraOptions::default() });
    map.settle();
}
