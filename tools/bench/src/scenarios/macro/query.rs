//! Queries for the features a loaded map drew, as an application asks for
//! what lies under the pointer or in an area of the screen. Each scenario
//! loads Liberty over Union Square, among downtown San Francisco's dense
//! labels, and measures only the queries.

use mln_engine::camera::CameraOptions;
use mln_engine::map::MapMode;
use mln_runtime::RenderedQueryGeometry;
use mln_style::geo::LatLng;
use mln_style::geometry::Point;

use super::VIEW;
use crate::meter;
use crate::scenario::{Bench, Kind, Scenario};
use crate::support::fixtures::{Fixtures, Tiles};
use crate::support::map::HeadlessMap;
use crate::support::random::Random;

pub(crate) const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "macro/query/point",
        kind: Kind::Macro,
        question: "What does finding the features drawn under the pointer cost, on a city's map dense with labels?",
        run: point,
    },
    Scenario {
        name: "macro/query/view",
        kind: Kind::Macro,
        question: "What does finding every feature drawn in the view cost, on a city's map dense with labels?",
        run: view,
    },
];

/// The question: what does a query at one point of the screen cost, as an
/// application makes to show what the pointer hovers or a tap picks? One
/// measured unit is one query, at each of 120 points spread over the view:
/// finding the symbols drawn there and the other features whose geometry
/// covers it, from every layer, and building their features. It also
/// reports the features the queries found.
fn point(bench: &mut Bench) {
    const QUERIES: usize = 120;

    let map = open(bench);
    let mut random = Random::new(1);
    let mut features = 0;
    for _ in 0..QUERIES {
        let point = Point::new(random.range(0.0, VIEW.width.into()), random.range(0.0, VIEW.height.into()));
        features += bench.measure(|| map.query_rendered_features(RenderedQueryGeometry::Point(point)).len());
    }
    bench.per_part("query");
    bench.count("features", features as u64);
}

/// The question: what does a query of the whole view cost, as an
/// application makes to list what the map shows, such as the places in
/// view? It finds every feature drawn in the view, symbols and the rest,
/// so it shows how a query's cost grows with what it finds. One query is
/// measured; it also reports the features it found.
fn view(bench: &mut Bench) {
    let map = open(bench);
    let max = Point::new(VIEW.width.into(), VIEW.height.into());
    let geometry = RenderedQueryGeometry::Box { min: Point::new(0.0, 0.0), max };
    let features = bench.measure(|| map.query_rendered_features(geometry).len());
    bench.count("features", features as u64);
}

/// Liberty over the street tiles at Union Square, zoom 16, loaded and
/// drawn with nothing left to load or fade. Writes the frame the queries
/// read as the image.
fn open(bench: &mut Bench) -> HeadlessMap {
    // No query draws.
    meter::leave_gpu_untimed();
    let fixtures = Fixtures::open(bench);
    let camera = CameraOptions {
        center: Some(LatLng::new(37.7880, -122.4075).expect("Union Square")),
        zoom: Some(16.0),
        ..Default::default()
    };
    let style = fixtures.style(Tiles::Street);
    let mut map = HeadlessMap::open(bench, &fixtures, VIEW, MapMode::Continuous, &style, &camera);
    map.settle();
    if let Some(path) = &bench.image {
        map.save_image(path);
    }
    map
}
