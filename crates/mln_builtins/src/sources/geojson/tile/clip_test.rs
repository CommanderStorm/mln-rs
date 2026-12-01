use approx::assert_ulps_eq;

use super::*;

fn vertices(points: &[(f64, f64)]) -> Vec<Vertex> {
    points.iter().map(|&(x, y)| Vertex::new(x, y, 0.0)).collect()
}

fn line(points: &[(f64, f64)]) -> Line {
    Line { points: vertices(points), ..Line::default() }
}

#[track_caller]
fn assert_points_eq(expected: &[(f64, f64)], actual: &[Vertex]) {
    assert_eq!(expected.len(), actual.len(), "{expected:?} != {actual:?}");
    for (&(x, y), vertex) in expected.iter().zip(actual) {
        assert_ulps_eq!(x, vertex.x);
        assert_ulps_eq!(y, vertex.y);
    }
}

/// A line or ring that crosses the band from 10 to 40 on x several times.
const ZIGZAG: [(f64, f64); 14] = [
    (0.0, 0.0),
    (50.0, 0.0),
    (50.0, 10.0),
    (20.0, 10.0),
    (20.0, 20.0),
    (30.0, 20.0),
    (30.0, 30.0),
    (50.0, 30.0),
    (50.0, 40.0),
    (25.0, 40.0),
    (25.0, 50.0),
    (0.0, 50.0),
    (0.0, 60.0),
    (25.0, 60.0),
];

/// A line's pieces within the band, each with where along the line it
/// starts and ends when cutting tracks line metrics.
#[test]
fn a_line_is_cut_into_the_pieces_within_the_band() {
    let mut zigzag = ZIGZAG.to_vec();
    zigzag.push((30.0, 60.0));
    let expected = [
        (&[(10.0, 0.0), (40.0, 0.0)][..], 10.0, 40.0),
        (&[(40.0, 10.0), (20.0, 10.0), (20.0, 20.0), (30.0, 20.0), (30.0, 30.0), (40.0, 30.0)], 70.0, 130.0),
        (&[(40.0, 40.0), (25.0, 40.0), (25.0, 50.0), (10.0, 50.0)], 160.0, 200.0),
        (&[(10.0, 60.0), (25.0, 60.0), (30.0, 60.0)], 230.0, 250.0),
    ];
    let mut pieces = Parts::new();
    clip_line::<X>(&line(&zigzag), 10.0, 40.0, true, &mut pieces);
    assert_eq!(expected.len(), pieces.len(), "{pieces:?}");
    for ((points, start, end), piece) in expected.iter().zip(&pieces) {
        assert_points_eq(points, &piece.points);
        assert_eq!((*start, *end), (piece.start, piece.end));
    }

    let mut pieces = Parts::new();
    clip_line::<X>(&line(&[(0.0, 0.0), (50.0, 0.0), (50.0, 10.0), (0.0, 10.0)]), 10.0, 40.0, false, &mut pieces);
    assert_eq!(2, pieces.len(), "{pieces:?}");
    assert_points_eq(&[(10.0, 0.0), (40.0, 0.0)], &pieces[0].points);
    assert_points_eq(&[(40.0, 10.0), (10.0, 10.0)], &pieces[1].points);
}

#[test]
fn a_ring_is_cut_along_the_band_and_closed() {
    let mut zigzag = ZIGZAG.to_vec();
    zigzag.push((0.0, 0.0));
    let clipped = clip_ring::<X>(&Ring { points: vertices(&zigzag), area: 0.0 }, 10.0, 40.0);
    #[rustfmt::skip]
    let expected = [
        (10.0, 0.0), (40.0, 0.0), (40.0, 10.0), (20.0, 10.0), (20.0, 20.0), (30.0, 20.0), (30.0, 30.0), (40.0, 30.0),
        (40.0, 40.0), (25.0, 40.0), (25.0, 50.0), (10.0, 50.0), (10.0, 60.0), (25.0, 60.0), (10.0, 24.0), (10.0, 0.0),
    ];
    assert_points_eq(&expected, &clipped.points);

    let square = vertices(&[(0.0, 0.0), (50.0, 0.0), (50.0, 10.0), (0.0, 10.0), (0.0, 0.0)]);
    let clipped = clip_ring::<X>(&Ring { points: square, area: 0.0 }, 10.0, 40.0);
    assert_points_eq(&[(10.0, 0.0), (40.0, 0.0), (40.0, 10.0), (10.0, 10.0), (10.0, 0.0)], &clipped.points);
}
