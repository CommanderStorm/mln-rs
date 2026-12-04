//! The `org.maplibre.location-puck` layer plugin implementation.

use glam::Vec2 as GlamVec2;
use mln_plugin::{
    Alignment, AttributeFormat, Color, ColorMode, CullFaceMode, DrawMode, DrawOptions, DrawRange, Draws, Error,
    EvaluateCx, EvaluatedLayer, Evaluation, FrameQueryCx, Host, LatLng, LayerDesc, LayerInput, LayerInstance,
    LayerPlugin, Mesh, MeshDesc, PrepareCx, Program, ProjectionVariant, PropertyDefault, PropertyDesc, RenderPasses,
    Resources, Result, TerrainMode, TileId, TileOrder, TileTransform, VertexAttribute, VertexBinding,
};

use crate::anchor::{anchors, to_screen};
use crate::parts::{Ground, parts};
use crate::program::create_program;

/// The style layer type name for [`LocationPuckPlugin`].
pub const LAYER_TYPE: &str = "org.maplibre.location-puck";

pub(crate) const SLOT_POSITION: u32 = 0;
pub(crate) const SLOT_BEARING: u32 = 1;
pub(crate) const SLOT_BEARING_VISIBLE: u32 = 2;
pub(crate) const SLOT_BEARING_RADIUS: u32 = 3;
pub(crate) const SLOT_BEARING_ARROW_COLOR: u32 = 4;
pub(crate) const SLOT_BEARING_ACCURACY: u32 = 5;
pub(crate) const SLOT_BEARING_ACCURACY_RADIUS: u32 = 6;
pub(crate) const SLOT_BEARING_ACCURACY_COLOR: u32 = 7;
pub(crate) const SLOT_ACCURACY_RADIUS: u32 = 8;
pub(crate) const SLOT_ACCURACY_COLOR: u32 = 9;
pub(crate) const SLOT_ACCURACY_BORDER_WIDTH: u32 = 10;
pub(crate) const SLOT_ACCURACY_BORDER_COLOR: u32 = 11;
pub(crate) const SLOT_RADIUS: u32 = 12;
pub(crate) const SLOT_COLOR: u32 = 13;
pub(crate) const SLOT_BORDER_WIDTH: u32 = 14;
pub(crate) const SLOT_BORDER_COLOR: u32 = 15;
pub(crate) const SLOT_SHADOW_RADIUS: u32 = 16;
pub(crate) const SLOT_SHADOW_COLOR: u32 = 17;
pub(crate) const SLOT_PERSPECTIVE_COMPENSATION: u32 = 18;
pub(crate) const SLOT_TILT_DISPLACEMENT: u32 = 19;

const fn blue(alpha: f32) -> Color {
    Color::rgba(43.0 / 255.0, 138.0 / 255.0, 240.0 / 255.0, alpha)
}

const PUCK_PROPERTIES: &[PropertyDesc<'static>] = &[
    PropertyDesc::paint("puck-position", PropertyDefault::LatLng(LatLng::new(0.0, 0.0))),
    PropertyDesc::paint("puck-bearing", PropertyDefault::RotationDegrees(0.0)),
    PropertyDesc::paint("puck-bearing-visible", PropertyDefault::Bool(false)),
    PropertyDesc::paint("puck-bearing-radius", PropertyDefault::Float(18.0)),
    PropertyDesc::paint("puck-bearing-arrow-color", PropertyDefault::Color(Color::WHITE)),
    PropertyDesc::paint("puck-bearing-accuracy", PropertyDefault::Float(0.0)),
    PropertyDesc::paint("puck-bearing-accuracy-radius", PropertyDefault::Float(64.0)),
    PropertyDesc::paint("puck-bearing-accuracy-color", PropertyDefault::Color(blue(0.3))),
    PropertyDesc::paint("puck-accuracy-radius", PropertyDefault::Float(0.0)),
    PropertyDesc::paint("puck-accuracy-color", PropertyDefault::Color(blue(0.15))),
    PropertyDesc::paint("puck-accuracy-border-width", PropertyDefault::Float(0.0)),
    PropertyDesc::paint("puck-accuracy-border-color", PropertyDefault::Color(blue(0.4))),
    PropertyDesc::paint("puck-radius", PropertyDefault::Float(8.0)),
    PropertyDesc::paint("puck-color", PropertyDefault::Color(blue(1.0))),
    PropertyDesc::paint("puck-border-width", PropertyDefault::Float(2.0)),
    PropertyDesc::paint("puck-border-color", PropertyDefault::Color(Color::WHITE)),
    PropertyDesc::paint("puck-shadow-radius", PropertyDefault::Float(0.0)),
    PropertyDesc::paint("puck-shadow-color", PropertyDefault::Color(Color::rgba(0.0, 0.0, 0.0, 0.25))),
    PropertyDesc::paint("puck-perspective-compensation", PropertyDefault::Float(0.85)),
    PropertyDesc::paint("puck-tilt-displacement", PropertyDefault::Float(0.0)),
];

/// Layer plugin for `org.maplibre.location-puck`.
///
/// Register it on an in-process registry with
/// `RegistryBuilder::add_layer_plugin(LocationPuckPlugin::new())` or over the
/// C Plugin ABI with
/// `mln_plugin_c::RegistryBuilder::register_layer(LocationPuckPlugin::new())`.
#[derive(Debug, Default)]
pub struct LocationPuckPlugin {
    program: Option<Program>,
    ground_depth_slot: u32,
}

impl LocationPuckPlugin {
    /// Creates an uninitialized `org.maplibre.location-puck` plugin ready to
    /// register.
    #[must_use]
    pub const fn new() -> Self {
        Self { program: None, ground_depth_slot: 0 }
    }
}

/// Per-layer render-thread instance for [`LocationPuckPlugin`].
pub struct LocationPuckInstance {
    program: Program,
    ground_depth_slot: u32,
    quad: Option<(ProjectionVariant, Mesh)>,
}

impl LocationPuckInstance {
    fn make_quad(&self, res: &mut Resources<'_>, variant: ProjectionVariant) -> Result<Mesh> {
        let corners: [[i16; 2]; 4] = [[-1, -1], [1, -1], [-1, 1], [1, 1]];
        let vertices =
            res.create_vertices(bytemuck::cast_slice(&corners), corners.len(), size_of::<[i16; 2]>() as u32)?;
        let indexes = res.create_indexes(&[0, 1, 2, 1, 2, 3])?;
        let attrs = [VertexAttribute::new("pos", AttributeFormat::Short2, 0)];
        let bindings = [VertexBinding {
            buffer: &vertices,
            stride: size_of::<[i16; 2]>() as u32,
            first_vertex: 0,
            attributes: &attrs,
        }];
        res.create_mesh(&MeshDesc {
            program: &self.program,
            projection_variant: variant,
            extra_defines: &[],
            paint_attributes: None,
            color_mode: ColorMode::AlphaBlended,
            cull_face_mode: CullFaceMode::DISABLED,
            draw_mode: DrawMode::Triangles,
            vertex_bindings: &bindings,
            vertex_count: corners.len(),
            instance_bindings: &[],
            indexes: &indexes,
            ranges: &[DrawRange::indexes(6)],
            textures: &[],
        })
    }
}

impl LayerPlugin for LocationPuckPlugin {
    type Instance = LocationPuckInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: LAYER_TYPE,
            input: LayerInput::Frame,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::StandsHidingBehindGround,
            is_volume: false,
            properties: PUCK_PROPERTIES,
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
        }
    }

    fn init(&mut self, host: &Host<'_>) -> Result<()> {
        let program = create_program(host)?;
        self.ground_depth_slot = program.texture_slot("ground_depth")?;
        self.program = Some(program);
        Ok(())
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        let program = self
            .program
            .clone()
            .ok_or_else(|| Error::invalid_state("LocationPuckPlugin::init must run before create_instance"))?;
        Ok(LocationPuckInstance { program, ground_depth_slot: self.ground_depth_slot, quad: None })
    }
}

impl LayerInstance for LocationPuckInstance {
    type TileResources = ();

    fn evaluate(&mut self, cx: EvaluateCx<'_>) -> Evaluation {
        if parts(cx.evaluated()).is_empty() {
            Evaluation::passes(RenderPasses::NONE)
        } else {
            Evaluation::passes(RenderPasses::TRANSLUCENT)
        }
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, draws: &mut Draws<'_>) {
        let evaluated = cx.evaluated();
        let frame = cx.frame();
        let frame_info = frame.info();
        let view = frame.view();
        let variant = cx.projection_variant();
        let ground_depth = frame.ground_depth_texture();

        let mut res = cx.resources();
        let needs_new = !matches!(&self.quad, Some((v, _)) if *v == variant);
        if needs_new && let Ok(mesh) = self.make_quad(&mut res, variant) {
            self.quad = Some((variant, mesh));
        }
        let Some((_, quad)) = &self.quad else {
            return;
        };
        let _ = quad.set_texture(&mut res, self.ground_depth_slot, ground_depth.as_ref());

        let position = evaluated.paint_lat_lng(SLOT_POSITION).unwrap_or_default();
        let height = |tile: TileId, [x, y]: [f64; 2]| {
            if frame_info.has_ground { f64::from(frame.ground_height(tile, x as f32, y as f32)) } else { 0.0 }
        };
        let part_list = parts(evaluated);
        let mut main = draws.main();
        for anchor in anchors(view, position, height) {
            let Ok(projection) = frame.tile_projection(
                anchor.tile,
                TileTransform { translate_anchor: Alignment::Map, ..TileTransform::default() },
            ) else {
                continue;
            };
            let at = Ground::new(evaluated, view, &anchor);
            for (order, part) in part_list.iter().enumerate() {
                let draw_ubo = at.draw(part, frame_info.pixel_ratio);
                let opts = DrawOptions { order: order as i64, ..DrawOptions::default() };
                let _ = main.push_at(quad, anchor.tile, &projection, opts, &[bytemuck::bytes_of(&draw_ubo)]);
            }
        }
    }

    fn hit_frame(&self, cx: &mut FrameQueryCx<'_>) {
        let evaluated = cx.evaluated();
        let view = cx.view();
        let position = evaluated.paint_lat_lng(SLOT_POSITION).unwrap_or_default();
        let geometry: Vec<GlamVec2> = cx.geometry().iter().map(|p| GlamVec2::new(p.x as f32, p.y as f32)).collect();
        let has_ground = cx.has_ground();
        let height = |tile: TileId, [x, y]: [f64; 2]| {
            if has_ground { f64::from(cx.ground_height(tile, x as f32, y as f32)) } else { 0.0 }
        };
        let part_list = parts(evaluated);
        let hit = anchors(view, position, height).iter().any(|anchor| {
            let ground = Ground::new(evaluated, view, anchor);
            let shows = || {
                !has_ground || cx.ground_visibility(anchor.tile, anchor.point[0], anchor.point[1], anchor.height) >= 0.5
            };
            let meets = part_list.iter().filter(|p| p.hit).any(|part| {
                let [center, x, y] = ground.square(part);
                let outline: Vec<[f64; 2]> = part
                    .outline()
                    .into_iter()
                    .map(|[cx_u, cy_u]| [center[0] + cx_u * x[0] + cy_u * y[0], center[1] + cx_u * x[1] + cy_u * y[1]])
                    .collect();
                let screen = |point: [f64; 2]| {
                    let s = to_screen(view, anchor.tile, point, anchor.height)?;
                    Some(GlamVec2::new(s.x as f32, s.y as f32))
                };
                polygons_intersect(&geometry, &visible_outline(&outline, screen))
            });
            meets && shows()
        });
        if hit {
            let _ = cx.push_point_feature(position);
        }
    }
}

fn visible_outline(ring: &[[f64; 2]], screen: impl Fn([f64; 2]) -> Option<GlamVec2>) -> Vec<GlamVec2> {
    let lerp = |a: [f64; 2], b: [f64; 2], t: f64| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    let mut outline = Vec::with_capacity(ring.len());
    for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        let (shown_a, shown_b) = (screen(a), screen(b));
        outline.extend(shown_a);
        let ((Some(last), None) | (None, Some(last))) = (shown_a, shown_b) else {
            continue;
        };
        let (from, to) = if shown_a.is_some() { (a, b) } else { (b, a) };
        let (mut last, mut shown, mut hidden) = (last, 0.0, 1.0);
        for _ in 0..16 {
            let mid = f64::midpoint(shown, hidden);
            match screen(lerp(from, to, mid)) {
                Some(point) => (last, shown) = (point, mid),
                None => hidden = mid,
            }
        }
        outline.push(last);
    }
    outline
}

fn polygons_intersect(a: &[GlamVec2], b: &[GlamVec2]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.iter().any(|&p| ring_contains(b, p)) || b.iter().any(|&p| ring_contains(a, p)) || rings_cross(a, b)
}

fn ring_contains(ring: &[GlamVec2], p: GlamVec2) -> bool {
    let mut inside = false;
    let mut j = ring.len().saturating_sub(1);
    for (i, &pi) in ring.iter().enumerate() {
        let pj = ring[j];
        if ((pi.y > p.y) != (pj.y > p.y)) && (p.x < (pj.x - pi.x) * (p.y - pi.y) / (pj.y - pi.y) + pi.x) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn rings_cross(a: &[GlamVec2], b: &[GlamVec2]) -> bool {
    for i in 0..a.len() {
        let (a0, a1) = (a[i], a[(i + 1) % a.len()]);
        for j in 0..b.len() {
            let (b0, b1) = (b[j], b[(j + 1) % b.len()]);
            if segments_intersect(a0, a1, b0, b1) {
                return true;
            }
        }
    }
    false
}

fn segments_intersect(a0: GlamVec2, a1: GlamVec2, b0: GlamVec2, b1: GlamVec2) -> bool {
    let r = a1 - a0;
    let s = b1 - b0;
    let denom = r.perp_dot(s);
    if denom == 0.0 {
        return false;
    }
    let qp = b0 - a0;
    let t = qp.perp_dot(s) / denom;
    let u = qp.perp_dot(r) / denom;
    (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)
}
