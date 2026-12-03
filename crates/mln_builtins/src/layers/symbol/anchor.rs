use glam::Vec2;
use mln_style::feature::GeometryCoordinate;

/// Where a symbol is placed: a point, and for a label along a line, the
/// line's angle there and the index of the segment the point is on.
#[derive(Clone, Copy, Debug, PartialEq, mln_wire::Wire)]
pub(crate) struct Anchor {
    pub(crate) point: Vec2,
    pub(crate) angle: f32,
    pub(crate) segment: Option<usize>,
}

impl Anchor {
    #[must_use]
    pub(crate) fn new(x: f32, y: f32, angle: f32, segment: Option<usize>) -> Self {
        Anchor { point: Vec2::new(x, y), angle, segment }
    }
}

/// A tile coordinate as a float vector.
#[must_use]
pub(crate) fn to_vec2(p: GeometryCoordinate) -> Vec2 {
    Vec2::new(f32::from(p.x), f32::from(p.y))
}

/// The segments of `line`, as their start and end points.
pub(crate) fn segments(line: &[GeometryCoordinate]) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
    line.windows(2).map(|w| (to_vec2(w[0]), to_vec2(w[1])))
}

/// The length of `line`.
#[must_use]
pub(crate) fn line_length(line: &[GeometryCoordinate]) -> f32 {
    segments(line).map(|(a, b)| a.distance(b)).sum()
}

/// Walks back along `line` from `point`, which is on the segment that starts
/// at vertex `segment`, to the first vertex at least `distance` back.
/// Returns that vertex's index and its distance from `point` along the line,
/// or the line's first vertex and its distance if none is that far back.
#[must_use]
pub(crate) fn vertex_behind(line: &[GeometryCoordinate], point: Vec2, segment: usize, distance: f32) -> (usize, f32) {
    let mut behind = 0.0;
    let mut next = point;
    for (i, &vertex) in line[..=segment].iter().enumerate().rev() {
        let vertex = to_vec2(vertex);
        behind += vertex.distance(next);
        next = vertex;
        if behind >= distance {
            return (i, behind);
        }
    }
    (0, behind)
}

/// The stretch of `line` from `before` back to `after` ahead of `distance`
/// along it, cut short by the line's ends, with each point mapped by `map`
/// and rounded, and an anchor at `distance` with `angle` on it.
#[must_use]
pub(crate) fn line_around(
    line: &[GeometryCoordinate],
    distance: f32,
    (before, after): (f32, f32),
    angle: f32,
    map: impl Fn(Vec2) -> Vec2,
) -> (Vec<GeometryCoordinate>, Anchor) {
    let (from, to) = (distance - before, distance + after);
    let mut around: Vec<GeometryCoordinate> = Vec::new();
    let push = |around: &mut Vec<GeometryCoordinate>, point: Vec2| {
        let point = map(point).round();
        let point = GeometryCoordinate::new(point.x as i16, point.y as i16);
        if around.last() != Some(&point) {
            around.push(point);
        }
    };
    let mut anchor = None;
    let mut segment_start = 0.0;
    for (a, b) in segments(line) {
        let segment_length = a.distance(b);
        let segment_end = segment_start + segment_length;
        if segment_end >= from && segment_start <= to {
            let at = |d: f32| {
                if segment_length > 0.0 { a + (b - a) * ((d - segment_start) / segment_length) } else { a }
            };
            push(&mut around, at(from.max(segment_start)));
            if anchor.is_none() && distance < segment_end {
                anchor = Some((map(at(distance)).round(), around.len() - 1));
            }
            push(&mut around, at(to.min(segment_end)));
        }
        segment_start = segment_end;
    }
    let (point, segment) = anchor.unwrap_or_else(|| {
        let end = line.last().copied().map_or(Vec2::ZERO, to_vec2);
        (map(end).round(), around.len().saturating_sub(2))
    });
    (around, Anchor { point, angle, segment: Some(segment) })
}

/// The point `distance` along `line` from its start; `None` past its end.
#[must_use]
pub(crate) fn point_along(line: &[GeometryCoordinate], distance: f32) -> Option<Vec2> {
    let mut segment_start = 0.0;
    for (a, b) in segments(line) {
        let segment_length = a.distance(b);
        let segment_end = segment_start + segment_length;
        if distance < segment_end {
            return Some(a + (b - a) * ((distance - segment_start) / segment_length));
        }
        segment_start = segment_end;
    }
    None
}

#[cfg(test)]
mod tests {
    use mln_style::geometry::Point;

    use super::*;

    #[test]
    fn the_line_around_an_anchor_reaches_as_far_as_asked_or_the_lines_ends() {
        let line = [Point::new(0, 0), Point::new(10, 0), Point::new(10, 10)];
        let points = |points: &[(i16, i16)]| points.iter().map(|&(x, y)| Point::new(x, y)).collect::<Vec<_>>();
        for (distance, reach, scale, (around, anchor, segment)) in [
            (8.0, (3.0, 5.0), 1.0, (points(&[(5, 0), (10, 0), (10, 3)]), (8.0, 0.0), 0)),
            (8.0, (3.0, 5.0), 2.0, (points(&[(10, 0), (20, 0), (20, 6)]), (16.0, 0.0), 0)),
            (12.0, (20.0, 20.0), 1.0, (points(&[(0, 0), (10, 0), (10, 10)]), (10.0, 2.0), 1)),
        ] {
            let (found, found_anchor) = line_around(&line, distance, reach, 0.5, |point| point * scale);
            assert_eq!(found, around, "at {distance}");
            assert_eq!(found_anchor, Anchor::new(anchor.0, anchor.1, 0.5, Some(segment)), "at {distance}");
        }
    }
}
