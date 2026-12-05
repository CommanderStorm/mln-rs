//! What an overlay draws: quads in logical pixels from the view's top-left
//! corner, each of one color, and the meshes that draw them.

use bytemuck::{Pod, Zeroable};
use mln_plugin::{
    AttributeFormat, Color, ColorMode, CullFaceMode, DepthMode, DrawMode, DrawOptions, DrawRange, Draws, Mesh,
    MeshDesc, Program, ProjectionVariant, Resources, Result, Vec2, VertexAttribute, VertexBinding,
};

/// The most quads one mesh draws: as many as the engine's shared quad
/// indexes reach.
const QUADS_PER_MESH: usize = u16::MAX as usize / 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 2],
    /// Premultiplied.
    color: [f32; 4],
}

/// Quads to draw over the view, each as four corners: the first two at one
/// end, the last two at the other.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Quads {
    vertices: Vec<Vertex>,
}

impl Quads {
    pub(crate) fn clear(&mut self) {
        self.vertices.clear();
    }

    fn quad(&mut self, corners: [Vec2; 4], color: Color) {
        let color = color.to_premultiplied();
        self.vertices.extend(corners.map(|corner| Vertex { pos: [corner.x, corner.y], color }));
    }

    /// The box from `min` to `max`, filled.
    pub(crate) fn rect(&mut self, min: Vec2, max: Vec2, color: Color) {
        let corners = [min, Vec2::new(max.x, min.y), Vec2::new(min.x, max.y), max];
        self.quad(corners, color);
    }

    /// A line `width` wide from `a` to `b`, which ends at them.
    pub(crate) fn line(&mut self, a: Vec2, b: Vec2, width: f32, color: Color) {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let length = dx.hypot(dy);
        if length <= 0.0 || !length.is_finite() {
            return;
        }
        let (nx, ny) = (-dy / length * width / 2.0, dx / length * width / 2.0);
        let corners = [
            Vec2::new(a.x + nx, a.y + ny),
            Vec2::new(a.x - nx, a.y - ny),
            Vec2::new(b.x + nx, b.y + ny),
            Vec2::new(b.x - nx, b.y - ny),
        ];
        self.quad(corners, color);
    }

    /// The edges of the box from `min` to `max`, a line `width` wide
    /// centered on each.
    pub(crate) fn outline(&mut self, min: Vec2, max: Vec2, width: f32, color: Color) {
        let half = width / 2.0;
        // The top and bottom lines cover the corners, which the sides meet.
        self.rect(Vec2::new(min.x - half, min.y - half), Vec2::new(max.x + half, min.y + half), color);
        self.rect(Vec2::new(min.x - half, max.y - half), Vec2::new(max.x + half, max.y + half), color);
        if max.y - min.y > width {
            self.rect(Vec2::new(min.x - half, min.y + half), Vec2::new(min.x + half, max.y - half), color);
            self.rect(Vec2::new(max.x - half, min.y + half), Vec2::new(max.x + half, max.y - half), color);
        }
    }

    /// The circle about `center` of `radius`, a line `width` wide.
    pub(crate) fn ring(&mut self, center: Vec2, radius: f32, width: f32, color: Color) {
        // Enough segments that none strays more than a tenth of a pixel from
        // the circle.
        let segments = (std::f32::consts::PI / (1.0 - 0.1 / radius.max(0.1)).clamp(-1.0, 1.0).acos())
            .ceil()
            .clamp(8.0, 256.0) as u32;
        let (inner, outer) = ((radius - width / 2.0).max(0.0), radius + width / 2.0);
        let at = |i: u32, r: f32| {
            let (sin, cos) = (i as f32 * std::f32::consts::TAU / segments as f32).sin_cos();
            Vec2::new(center.x + cos * r, center.y + sin * r)
        };
        for i in 0..segments {
            self.quad([at(i, outer), at(i, inner), at(i + 1, outer), at(i + 1, inner)], color);
        }
    }
}

/// The meshes of the quads an overlay drew last, which it draws again while
/// its quads and the layer's projection variant stay the same.
pub(crate) struct QuadMeshes {
    program: Program,
    drawn: Option<(ProjectionVariant, Quads)>,
    meshes: Vec<Mesh>,
}

impl QuadMeshes {
    pub(crate) fn new(program: Program) -> Self {
        Self { program, drawn: None, meshes: Vec::new() }
    }

    /// Draws `quads` over the frame, with meshes of `variant`.
    pub(crate) fn draw(
        &mut self,
        res: &mut Resources<'_>,
        draws: &mut Draws<'_>,
        variant: ProjectionVariant,
        quads: &Quads,
    ) -> Result<()> {
        if self.drawn.as_ref().is_none_or(|(drawn_variant, drawn)| *drawn_variant != variant || drawn != quads) {
            self.drawn = None;
            self.meshes = quads
                .vertices
                .chunks(QUADS_PER_MESH * 4)
                .map(|chunk| self.mesh(res, variant, chunk))
                .collect::<Result<_>>()?;
            self.drawn = Some((variant, Quads { vertices: quads.vertices.clone() }));
        }
        let mut main = draws.main();
        let draw = DrawOptions { depth: DepthMode::Layer { sub_layer: 0, write: false }, ..DrawOptions::default() };
        for mesh in &self.meshes {
            main.push(mesh, draw, &[])?;
        }
        Ok(())
    }

    fn mesh(&self, res: &mut Resources<'_>, variant: ProjectionVariant, vertices: &[Vertex]) -> Result<Mesh> {
        let stride = size_of::<Vertex>() as u32;
        let buffer = res.create_vertices(bytemuck::cast_slice(vertices), vertices.len(), stride)?;
        let indexes = res.quad_indexes()?;
        let attributes = [
            VertexAttribute::new("pos", AttributeFormat::Float2, 0),
            VertexAttribute::new("color", AttributeFormat::Float4, size_of::<[f32; 2]>() as u32),
        ];
        let bindings = [VertexBinding { buffer: &buffer, stride, first_vertex: 0, attributes: &attributes }];
        let index_count = u32::try_from(vertices.len() / 4 * 6).unwrap_or(u32::MAX);
        res.create_mesh(&MeshDesc {
            program: &self.program,
            projection_variant: variant,
            extra_defines: &[],
            paint_attributes: None,
            color_mode: ColorMode::AlphaBlended,
            cull_face_mode: CullFaceMode::DISABLED,
            draw_mode: DrawMode::Triangles,
            vertex_bindings: &bindings,
            vertex_count: vertices.len(),
            instance_bindings: &[],
            indexes: &indexes,
            ranges: &[DrawRange::indexes(index_count)],
            textures: &[],
        })
    }
}
