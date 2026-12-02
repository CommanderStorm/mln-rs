use mln_style::geometry::Point;

use super::{Polygon, polylabel};

/// A polygon of polylabel's fixtures (testdata/polylabel).
fn fixture(name: &str) -> Polygon<f64> {
    let path =
        std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata/polylabel").join(name);
    let rings: Vec<Vec<[f64; 2]>> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    rings.into_iter().map(|ring| ring.into_iter().map(|[x, y]| Point::new(x, y)).collect()).collect()
}

fn ring(points: &[(f64, f64)]) -> Polygon<f64> {
    vec![points.iter().map(|&(x, y)| Point::new(x, y)).collect()]
}

#[test]
fn polylabel_finds_the_pole_of_inaccessibility_to_its_precision() {
    for (polygon, precision, expected) in [
        (fixture("water1.json"), 1.0, (3_865.850_097_656_25, 2_124.878_417_968_75)),
        (fixture("water1.json"), 50.0, (3_854.296_875, 2_123.828_125)),
        (fixture("water2.json"), 1.0, (3263.5, 3263.5)),
        // Degenerate polygons, without an inside, still have a pole.
        (ring(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (0.0, 0.0)]), 1.0, (0.0, 0.0)),
        (ring(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)]), 1.0, (0.0, 0.0)),
    ] {
        assert_eq!(polylabel(&polygon, precision), Some(Point::new(expected.0, expected.1)), "{:?}", polygon[0][0]);
    }
}
