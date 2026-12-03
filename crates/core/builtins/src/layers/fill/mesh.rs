//! Fill meshes: the triangles that fill polygons, and the lines that
//! outline them, over the same vertices.

use glam::DVec2;
use mln_engine::tile::geometry_tile_data::limit_holes;
use mln_style::constants::EXTENT;
use mln_style::feature::{GeometryCollection, classify_rings, signed_area};
use mln_style::geometry::Point;
use mln_style::tile_id::CanonicalTileID;

use crate::layers::fill::bucket::FillLayoutVertex;
use crate::layers::fill::corners::{FillArcVertex, Moving, RoundedPolygon, round_polygon};
use crate::layers::segments::{Indexed, VertexBuffer};
use crate::layers::subdivision::{
    TILE_BORDER_STRIP_WIDTH, add_tile_border_strips, subdivide_polygon, subdivide_triangles, subdivide_vertex_line,
};
use crate::layers::tessellator::Tessellator;

/// The buffers of a fill bucket that its polygons' meshes go in.
pub(crate) struct FillBuffers<'a> {
    pub(crate) vertices: &'a mut Vec<FillLayoutVertex>,
    /// Where the outline segment that starts at each vertex ends, the
    /// vertex itself where none does.
    pub(crate) outline_ends: &'a mut Vec<FillLayoutVertex>,
    pub(crate) triangles: Indexed<'a>,
    pub(crate) lines: Indexed<'a>,
    /// Of a bucket whose fills round their corners, how each vertex moves
    /// with the corner distance, and each outline end.
    pub(crate) arcs: Option<ArcBuffers<'a>>,
}

/// The arcs of a bucket's vertices and outline ends
/// ([`FillBuffers::arcs`]), one for each.
pub(crate) struct ArcBuffers<'a> {
    pub(crate) vertices: &'a mut Vec<FillArcVertex>,
    pub(crate) outline_ends: &'a mut Vec<FillArcVertex>,
}

/// A bucket's vertices and their arcs, which [`Indexed`] copies together.
struct WithArcs<'a> {
    vertices: &'a mut Vec<FillLayoutVertex>,
    arcs: &'a mut Vec<FillArcVertex>,
}

impl VertexBuffer for WithArcs<'_> {
    fn len(&self) -> usize {
        self.vertices.len()
    }

    fn push_copy(&mut self, source: usize) {
        self.vertices.push(self.vertices[source]);
        self.arcs.push(self.arcs[source]);
    }
}

impl FillBuffers<'_> {
    /// Adds the meshes of the polygons of `geometry`, a tile's rings. A
    /// `granularity` of 2 or more subdivides them on a grid of that many
    /// cells per axis, for the globe. Otherwise a geometry that carries
    /// triangles, as MLT tiles' do, is filled with them unless they point
    /// past its vertices or the bucket rounds corners.
    pub(crate) fn add_polygons(
        &mut self,
        geometry: &GeometryCollection,
        canonical: &CanonicalTileID,
        granularity: u32,
        tessellator: &mut Tessellator,
    ) {
        if granularity < 2 && self.arcs.is_none() && self.add_carried_triangles(geometry) {
            return;
        }
        for mut polygon in classify_rings(geometry) {
            // Bounds earcut's work on polygons with very many holes.
            limit_holes(&mut polygon, 500);
            if self.arcs.is_some()
                && let Some(rounded) = round_polygon(&polygon)
            {
                self.add_rounded(&rounded, canonical, granularity, tessellator);
                continue;
            }
            let first = self.vertices.len();
            if granularity >= 2 {
                let mut mesh = subdivide_polygon(&polygon, canonical, granularity, true, tessellator);
                add_tile_border_strips(&mut mesh, canonical, TILE_BORDER_STRIP_WIDTH);
                if mesh.triangles.is_empty() && mesh.lines.is_empty() {
                    continue;
                }
                self.vertices.extend(mesh.vertices.iter().map(|&p| FillLayoutVertex::new(p)));
                self.triangles.add(self.vertices, first, mesh.triangles.iter().copied());
                self.lines.add(self.vertices, first, mesh.lines.iter().copied());
                self.add_outline_ends(first, &mesh.lines);
            } else {
                self.add_rings(&polygon, tessellator.triangulate(&polygon), |_| true);
            }
            self.extend_arcs();
        }
    }

    /// Gives the vertices and outline ends added since the arcs last were
    /// arcs that don't move, in a bucket that rounds corners.
    fn extend_arcs(&mut self) {
        if let Some(arcs) = &mut self.arcs {
            arcs.vertices.resize(self.vertices.len(), FillArcVertex::default());
            arcs.outline_ends.resize(self.outline_ends.len(), FillArcVertex::default());
        }
    }

    /// Adds the mesh of `rounded`, the polygon of the tile `canonical` with
    /// its corners rounded, subdivided as [`FillBuffers::add_polygons`]
    /// subdivides with `granularity`.
    fn add_rounded(
        &mut self,
        rounded: &RoundedPolygon,
        canonical: &CanonicalTileID,
        granularity: u32,
        tessellator: &mut Tessellator,
    ) {
        let core_rings: Vec<Vec<Point<f64>>> = rounded
            .core
            .iter()
            .map(|ring| ring.iter().map(|&i| point(rounded.vertices[i as usize].at_max())).collect())
            .collect();
        let core_vertices: Vec<u32> = rounded.core.iter().flatten().copied().collect();
        let mut triangles: Vec<[u32; 3]> =
            tessellator.triangulate(&core_rings).iter().map(|t| t.map(|i| core_vertices[i as usize])).collect();
        triangles.extend_from_slice(&rounded.corners);

        let mut lines = Vec::new();
        let vertices: Vec<Moving> = if granularity < 2 {
            for outline in &rounded.outlines {
                lines.extend(closed_lines(outline));
            }
            rounded.vertices.clone()
        } else {
            let (mut vertices, subdivided) = subdivide_rounded(rounded, &triangles, canonical, granularity);
            triangles = subdivided;
            add_subdivided_outlines(rounded, granularity, &mut vertices, &mut lines);
            if canonical.z == 0 {
                let inside = |i: &u32| (0.0..=f64::from(EXTENT)).contains(&vertices[*i as usize].at_max().x);
                lines.retain(|line| line.iter().all(inside));
            }
            vertices
        };
        if triangles.is_empty() && lines.is_empty() {
            return;
        }

        self.extend_arcs();
        let Some(arcs) = &mut self.arcs else {
            return;
        };
        let first = self.vertices.len();
        for vertex in &vertices {
            let (pos, arc) = vertex.vertex();
            self.vertices.push(pos);
            arcs.vertices.push(arc);
        }
        let mut buffer = WithArcs { vertices: self.vertices, arcs: arcs.vertices };
        self.triangles.add(&mut buffer, first, triangles);
        self.lines.add(&mut buffer, first, lines.iter().copied());
        self.add_outline_ends(first, &lines);
    }

    /// Adds the mesh of `geometry` with the triangles it carries, over all
    /// its rings, and the outline of each ring with an area, unless the
    /// triangles point past its vertices. Returns whether it did.
    fn add_carried_triangles(&mut self, geometry: &GeometryCollection) -> bool {
        let (triangles, []) = geometry.triangles().as_chunks::<3>() else {
            return false;
        };
        let vertex_count: usize = geometry.iter().map(Vec::len).sum();
        if triangles.is_empty() || triangles.iter().flatten().any(|&i| i as usize >= vertex_count) {
            return false;
        }
        // The rings that earcut would outline: classify_rings drops those
        // without an area, unless there is only one.
        let single = geometry.len() <= 1;
        self.add_rings(geometry, triangles, |ring| single || signed_area(ring) != 0.0);
        true
    }

    /// Adds the mesh of `rings`, filled with `triangles` and outlined
    /// around each ring that `outlined` picks.
    fn add_rings(
        &mut self,
        rings: &[Vec<Point<i16>>],
        triangles: &[[u32; 3]],
        outlined: impl Fn(&[Point<i16>]) -> bool + Clone,
    ) {
        let first = self.vertices.len();
        for ring in rings {
            self.vertices.extend(ring.iter().map(|&p| FillLayoutVertex::new(p)));
        }
        self.triangles.add(self.vertices, first, triangles.iter().copied());
        self.lines.add(self.vertices, first, ring_outlines(rings, outlined.clone()));

        // Each vertex of an outlined ring ends at the next, and its last at
        // its first. The copies that drawing the mesh made end where they
        // start.
        let mut start = first;
        for ring in rings {
            let end = start + ring.len();
            if outlined(ring) && end > start {
                self.outline_ends.extend_from_slice(&self.vertices[start + 1..end]);
                self.outline_ends.push(self.vertices[start]);
            } else {
                self.outline_ends.extend_from_slice(&self.vertices[start..end]);
            }
            start = end;
        }
        let copies = self.outline_ends.len();
        self.outline_ends.extend_from_slice(&self.vertices[copies..]);
    }

    /// Adds the outline ends of the vertices that adding a mesh from
    /// `first` added, from the mesh's `lines`. The copies that drawing the
    /// mesh made end where they start, and a vertex that starts a second
    /// line, as one where two rings touch does, gets a copy to start it
    /// from.
    ///
    /// Of a bucket that rounds corners, the arcs of the outline ends follow
    /// their vertices', and a vertex is the same as another only with the
    /// same arc.
    fn add_outline_ends(&mut self, first: usize, lines: &[[u32; 2]]) {
        let start = self.outline_ends.len();
        self.outline_ends.extend_from_slice(&self.vertices[start..]);
        if let Some(arcs) = &mut self.arcs {
            arcs.vertices.resize(self.vertices.len(), FillArcVertex::default());
            arcs.outline_ends.extend_from_slice(&arcs.vertices[start..]);
        }
        let arc = |arcs: &Option<ArcBuffers<'_>>, i: usize| arcs.as_ref().map(|arcs| arcs.vertices[i]);
        let end_arc = |arcs: &Option<ArcBuffers<'_>>, i: usize| arcs.as_ref().map(|arcs| arcs.outline_ends[i]);
        for &[from, to] in lines {
            let (from, to) = (first + from as usize, first + to as usize);
            let end = (self.vertices[to], arc(&self.arcs, to));
            if (self.vertices[from], arc(&self.arcs, from)) == end {
                continue;
            }
            if (self.outline_ends[from], end_arc(&self.arcs, from)) == (self.vertices[from], arc(&self.arcs, from)) {
                self.outline_ends[from] = end.0;
                if let Some(arcs) = &mut self.arcs {
                    arcs.outline_ends[from] = arcs.vertices[to];
                }
            } else {
                self.vertices.push(self.vertices[from]);
                self.outline_ends.push(end.0);
                if let Some(arcs) = &mut self.arcs {
                    arcs.vertices.push(arcs.vertices[from]);
                    arcs.outline_ends.push(arcs.vertices[to]);
                }
            }
        }
    }
}

/// `p` as a point for earcut.
fn point(p: DVec2) -> Point<f64> {
    Point::new(p.x, p.y)
}

/// The lines that join `ring`'s vertices in order, and its last to its
/// first.
fn closed_lines(ring: &[u32]) -> impl Iterator<Item = [u32; 2]> + '_ {
    (0..ring.len()).map(|k| [ring[k], ring[(k + 1) % ring.len()]])
}

/// The vertices and `triangles` of `rounded`, triangulated with its
/// vertices at their corners' greatest distances, subdivided on the tile
/// `canonical`'s grid of `granularity` cells per axis, with tile border
/// strips.
///
/// A vertex that subdivision adds moves with the triangle it lies in,
/// interpolated from its vertices, which move with one corner or not at
/// all: each piece of a triangle moves as the triangle does, and so stays
/// inside it at every distance.
fn subdivide_rounded(
    rounded: &RoundedPolygon,
    triangles: &[[u32; 3]],
    canonical: &CanonicalTileID,
    granularity: u32,
) -> (Vec<Moving>, Vec<[u32; 3]>) {
    let points: Vec<Point<i16>> = rounded.vertices.iter().map(|v| tile_point(v.at_max())).collect();
    let (mut mesh, sources) = subdivide_triangles(&points, triangles, canonical, granularity);
    let position = |p: Point<i16>| DVec2::new(f64::from(p.x), f64::from(p.y));
    let mut vertices: Vec<Moving> = mesh
        .vertices
        .iter()
        .zip(&sources)
        .enumerate()
        .map(|(i, (&p, &source))| {
            // The polygon's own vertices come first, each its own.
            if let Some(vertex) = rounded.vertices.get(i) {
                return *vertex;
            }
            let p = position(p);
            triangles
                .get(source as usize)
                .and_then(|triangle| {
                    let corners = triangle.map(|i| position(points[i as usize]));
                    let weights = weights(p, corners)?;
                    let vertices = triangle.map(|i| &rounded.vertices[i as usize]);
                    Moving::mix(&[(weights[0], vertices[0]), (weights[1], vertices[1]), (weights[2], vertices[2])])
                })
                .unwrap_or_else(|| Moving::fixed(p))
        })
        .collect();
    add_tile_border_strips(&mut mesh, canonical, TILE_BORDER_STRIP_WIDTH);
    vertices.extend(mesh.vertices[vertices.len()..].iter().map(|&p| Moving::fixed(position(p))));
    (vertices, mesh.triangles)
}

/// The weights of the `corners` of a triangle that sum to `p`, or `None`
/// for a triangle without an area. Subdivision rounds the vertices it adds
/// to whole units, so `p` takes the weights of the nearest point on an edge
/// that it lies within a unit of: the triangles of an arc can be thin
/// enough that the rounding would otherwise throw their weights far off.
fn weights(p: DVec2, corners: [DVec2; 3]) -> Option<[f64; 3]> {
    const ON_EDGE: f64 = 1.0;

    let area = (corners[1] - corners[0]).perp_dot(corners[2] - corners[0]);
    if area == 0.0 {
        return None;
    }
    let nearest_edge = (0..3)
        .filter_map(|k| {
            let (a, b) = (corners[(k + 1) % 3], corners[(k + 2) % 3]);
            let edge = b - a;
            let length_squared = edge.length_squared();
            (length_squared > 0.0).then(|| {
                let t = ((p - a).dot(edge) / length_squared).clamp(0.0, 1.0);
                ((a + edge * t - p).length(), k, t)
            })
        })
        .filter(|&(distance, _, _)| distance < ON_EDGE)
        .min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, k, t)) = nearest_edge {
        let mut weights = [0.0; 3];
        weights[(k + 1) % 3] = 1.0 - t;
        weights[(k + 2) % 3] = t;
        return Some(weights);
    }
    let weight =
        |k: usize| ((corners[(k + 2) % 3] - corners[(k + 1) % 3]).perp_dot(p - corners[(k + 1) % 3]) / area).max(0.0);
    let weights = [weight(0), weight(1), weight(2)];
    let sum: f64 = weights.iter().sum();
    (sum > 0.0).then(|| weights.map(|w| w / sum))
}

/// Appends to `vertices` the outlines of `rounded`, subdivided on a grid of
/// `granularity` cells per axis, and to `lines` the lines between them. A
/// vertex that subdivision adds moves with the ends of its line.
fn add_subdivided_outlines(
    rounded: &RoundedPolygon,
    granularity: u32,
    vertices: &mut Vec<Moving>,
    lines: &mut Vec<[u32; 2]>,
) {
    for outline in &rounded.outlines {
        let ring_first = vertices.len() as u32;
        for [from, to] in closed_lines(outline) {
            let (a, b) = (&rounded.vertices[from as usize], &rounded.vertices[to as usize]);
            vertices.push(*a);
            let (pa, pb) = (a.at_max(), b.at_max());
            let edge = pb - pa;
            let crossings = subdivide_vertex_line(&[tile_point(pa), tile_point(pb)], granularity, false);
            for p in crossings.iter().skip(1).take(crossings.len().saturating_sub(2)) {
                let p = DVec2::new(f64::from(p.x), f64::from(p.y));
                let t = ((p - pa).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
                vertices.push(Moving::mix(&[(1.0 - t, a), (t, b)]).unwrap_or_else(|| Moving::fixed(p)));
            }
        }
        let ring_end = vertices.len() as u32;
        if ring_end > ring_first {
            lines.extend((ring_first..ring_end).map(|i| [i, if i + 1 == ring_end { ring_first } else { i + 1 }]));
        }
    }
}

/// `p` rounded to a tile coordinate.
fn tile_point(p: DVec2) -> Point<i16> {
    Point::new(p.x.round() as i16, p.y.round() as i16)
}

/// The lines around each of `rings` that `outlined` picks, between the
/// vertices of all of them laid end to end.
fn ring_outlines<R: AsRef<[Point<i16>]>, F: Fn(&[Point<i16>]) -> bool + Clone>(
    rings: &[R],
    outlined: F,
) -> RingOutlines<'_, R, F> {
    RingOutlines { rings, outlined, start: 0, next: 0, end: 0, closing: None }
}

/// The iterator of [`ring_outlines`].
#[derive(Clone)]
struct RingOutlines<'a, R, F> {
    rings: &'a [R],
    outlined: F,
    /// Where the next ring's vertices start.
    start: u32,
    /// The current ring's next line starts at `next`, until `end`, and then
    /// the line that closes it, if it doesn't repeat its first point.
    next: u32,
    end: u32,
    closing: Option<[u32; 2]>,
}

impl<R: AsRef<[Point<i16>]>, F: Fn(&[Point<i16>]) -> bool> Iterator for RingOutlines<'_, R, F> {
    type Item = [u32; 2];

    fn next(&mut self) -> Option<[u32; 2]> {
        loop {
            if self.next + 1 < self.end {
                self.next += 1;
                return Some([self.next - 1, self.next]);
            }
            if let Some(closing) = self.closing.take() {
                return Some(closing);
            }
            let (ring, rest) = self.rings.split_first()?;
            let ring = ring.as_ref();
            self.rings = rest;
            let start = self.start;
            self.start += ring.len() as u32;
            if (self.outlined)(ring) {
                (self.next, self.end) = (start, self.start);
                self.closing = (ring.first() != ring.last()).then(|| [self.start - 1, start]);
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        // The current ring's lines; later rings may add more.
        let lines = self.end.saturating_sub(self.next + 1) as usize + usize::from(self.closing.is_some());
        (lines, None)
    }
}

#[cfg(test)]
#[path = "mesh_test.rs"]
mod tests;
