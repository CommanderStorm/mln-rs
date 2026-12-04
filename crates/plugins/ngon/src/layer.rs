//! The `org.maplibre.ngon` layer plugin implementation.

use core::f32::consts::PI;

use glam::Vec2 as GlamVec2;
use mln_plugin::{
    Alignment, AttributeFormat, Color, ColorMode, CullFaceMode, DrawMode, DrawOptions, DrawRange, Draws, Error,
    EvaluateCx, EvaluatedLayer, Evaluation, Frame, GroundHeights, Hit, HitCx, Host, LayerDesc, LayerInput,
    LayerInstance, LayerPlugin, MapMode, Mesh, MeshDesc, PointI16, PrepareCx, Program, ProjectionUbo, PropertyDefault,
    PropertyDesc, RenderPasses, Result, TerrainMode, TileBuildCx, TileCx, TileGeometry, TileGeometryBuilder, TileId,
    TileOrder, TileTransform, Vec2, VertexAttribute, VertexBinding,
};

use crate::program::{NgonDrawableUbo, NgonEvaluatedPropsUbo, create_program};

/// The style layer type name for [`NgonPlugin`].
pub const LAYER_TYPE: &str = "org.maplibre.ngon";

const SLOT_RADIUS: u32 = 0;
const SLOT_CORNERS: u32 = 1;
const SLOT_ROTATE: u32 = 2;
const SLOT_COLOR: u32 = 3;
const SLOT_BLUR: u32 = 4;
const SLOT_OPACITY: u32 = 5;
const SLOT_STROKE_WIDTH: u32 = 6;
const SLOT_STROKE_COLOR: u32 = 7;
const SLOT_STROKE_OPACITY: u32 = 8;
const SLOT_TRANSLATE: u32 = 9;
const SLOT_TRANSLATE_ANCHOR: u32 = 10;
const SLOT_PITCH_ALIGNMENT: u32 = 11;
const SLOT_PITCH_SCALE: u32 = 12;

const ALIGNMENT_TWO: &[&str] = &["map", "viewport"];
const ALIGNMENT_THREE: &[&str] = &["map", "viewport", "auto"];

const NGON_PROPERTIES: &[PropertyDesc<'static>] = &[
    PropertyDesc::paint_data_driven("ngon-radius", "radius", PropertyDefault::Float(5.0)),
    PropertyDesc::paint_data_driven("ngon-corners", "corners", PropertyDefault::Float(5.0)),
    PropertyDesc::paint_data_driven("ngon-rotate", "rotate", PropertyDefault::Float(0.0)),
    PropertyDesc::paint_data_driven("ngon-color", "color", PropertyDefault::Color(Color::BLACK)),
    PropertyDesc::paint_data_driven("ngon-blur", "blur", PropertyDefault::Float(0.0)),
    PropertyDesc::paint_data_driven("ngon-opacity", "opacity", PropertyDefault::Float(1.0)),
    PropertyDesc::paint_data_driven("ngon-stroke-width", "stroke_width", PropertyDefault::Float(0.0)),
    PropertyDesc::paint_data_driven("ngon-stroke-color", "stroke_color", PropertyDefault::Color(Color::BLACK)),
    PropertyDesc::paint_data_driven("ngon-stroke-opacity", "stroke_opacity", PropertyDefault::Float(1.0)),
    PropertyDesc::paint("ngon-translate", PropertyDefault::Vec2(Vec2::new(0.0, 0.0))),
    PropertyDesc::paint("ngon-translate-anchor", PropertyDefault::Enum { variants: ALIGNMENT_TWO, default_index: 0 }),
    PropertyDesc::paint("ngon-pitch-alignment", PropertyDefault::Enum { variants: ALIGNMENT_THREE, default_index: 1 }),
    PropertyDesc::paint("ngon-pitch-scale", PropertyDefault::Enum { variants: ALIGNMENT_TWO, default_index: 0 }),
];

const EXTENT: i32 = 8192;
const RANGE_QUADS: usize = u16::MAX as usize / 4;

/// Layer plugin for `org.maplibre.ngon`.
///
/// Register it on an in-process registry with
/// `RegistryBuilder::add_layer_plugin(NgonPlugin::new())` or over the C Plugin
/// ABI with `mln_plugin_c::RegistryBuilder::register_layer(NgonPlugin::new())`.
#[derive(Debug, Default)]
pub struct NgonPlugin {
    program: Option<Program>,
    ground_depth_slot: u32,
}

impl NgonPlugin {
    /// Creates an uninitialized `org.maplibre.ngon` plugin ready to register.
    #[must_use]
    pub const fn new() -> Self {
        Self { program: None, ground_depth_slot: 0 }
    }
}

/// Per-layer render-thread instance for [`NgonPlugin`].
pub struct NgonInstance {
    program: Program,
    ground_depth_slot: u32,
}

/// Per-tile GPU resources for [`NgonInstance`].
pub struct NgonTileResources {
    mesh: Mesh,
    ground_heights: GroundHeights,
}

fn alignment_from_slot(evaluated: EvaluatedLayer<'_>, slot: u32) -> Alignment {
    if evaluated.paint_enum(slot).unwrap_or(0) == 0 { Alignment::Map } else { Alignment::Viewport }
}

fn decode_centers(metadata: &[u8]) -> Vec<PointI16> {
    metadata
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| PointI16::new(i16::from_ne_bytes([chunk[0], chunk[1]]), i16::from_ne_bytes([chunk[2], chunk[3]])))
        .collect()
}

fn ngon_uniforms(
    evaluated: EvaluatedLayer<'_>,
    tile_id: TileId,
    geometry: TileGeometry<'_>,
    frame: Frame<'_>,
) -> Result<(NgonDrawableUbo, ProjectionUbo)> {
    let view = frame.view();
    let zoom = view.info().zoom as f32;
    let frame_info = frame.info();
    let layer_id = evaluated.id();
    let translate = evaluated.paint_vec2(SLOT_TRANSLATE)?;
    let translate_anchor = alignment_from_slot(evaluated, SLOT_TRANSLATE_ANCHOR);
    let pitch_with_map = evaluated.paint_enum(SLOT_PITCH_ALIGNMENT)? == 0;
    let projection = frame.tile_projection(
        tile_id,
        TileTransform { translate: translate.into(), translate_anchor, ..TileTransform::default() },
    )?;
    let pixels_to_tile_units = tile_id.pixels_to_tile_units(1.0, zoom);
    let draw = NgonDrawableUbo {
        matrix: projection.fallback_matrix,
        extrude_scale: if pitch_with_map { [pixels_to_tile_units; 2] } else { frame_info.pixels_to_gl_units },
        radius_t: geometry.binder_interpolation_factor(layer_id, SLOT_RADIUS, zoom),
        corners_t: geometry.binder_interpolation_factor(layer_id, SLOT_CORNERS, zoom),
        rotate_t: geometry.binder_interpolation_factor(layer_id, SLOT_ROTATE, zoom),
        color_t: geometry.binder_interpolation_factor(layer_id, SLOT_COLOR, zoom),
        blur_t: geometry.binder_interpolation_factor(layer_id, SLOT_BLUR, zoom),
        opacity_t: geometry.binder_interpolation_factor(layer_id, SLOT_OPACITY, zoom),
        stroke_width_t: geometry.binder_interpolation_factor(layer_id, SLOT_STROKE_WIDTH, zoom),
        stroke_color_t: geometry.binder_interpolation_factor(layer_id, SLOT_STROKE_COLOR, zoom),
        stroke_opacity_t: geometry.binder_interpolation_factor(layer_id, SLOT_STROKE_OPACITY, zoom),
        globe_extrude_scale: view.globe_extrude_scale(tile_id),
    };
    Ok((draw, projection))
}

fn ngon_props(evaluated: EvaluatedLayer<'_>) -> Result<NgonEvaluatedPropsUbo> {
    let color = evaluated.paint_color(SLOT_COLOR)?.to_premultiplied();
    let stroke_color = evaluated.paint_color(SLOT_STROKE_COLOR)?.to_premultiplied();
    let scale_with_map = i32::from(evaluated.paint_enum(SLOT_PITCH_SCALE)? == 0);
    let pitch_with_map = i32::from(evaluated.paint_enum(SLOT_PITCH_ALIGNMENT)? == 0);
    Ok(NgonEvaluatedPropsUbo {
        color,
        stroke_color,
        radius: evaluated.paint_f32(SLOT_RADIUS)?,
        corners: evaluated.paint_f32(SLOT_CORNERS)?,
        rotate: evaluated.paint_f32(SLOT_ROTATE)?,
        blur: evaluated.paint_f32(SLOT_BLUR)?,
        opacity: evaluated.paint_f32(SLOT_OPACITY)?,
        stroke_width: evaluated.paint_f32(SLOT_STROKE_WIDTH)?,
        stroke_opacity: evaluated.paint_f32(SLOT_STROKE_OPACITY)?,
        scale_with_map,
        pitch_with_map,
        pad1: 0.0,
        pad2: 0.0,
        pad3: 0.0,
    })
}

impl LayerPlugin for NgonPlugin {
    type Instance = NgonInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: LAYER_TYPE,
            input: LayerInput::GeometryTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::StandsHidingBehindGround,
            is_volume: false,
            properties: NGON_PROPERTIES,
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
            .ok_or_else(|| Error::invalid_state("NgonPlugin::init must run before create_instance"))?;
        Ok(NgonInstance { program, ground_depth_slot: self.ground_depth_slot })
    }

    fn build_tile_geometry(&self, cx: &mut TileBuildCx<'_>, out: &mut TileGeometryBuilder<'_>) -> Result<()> {
        let all = cx.mode() == MapMode::Tile;
        let in_tile = |p: PointI16| (0..EXTENT).contains(&i32::from(p.x)) && (0..EXTENT).contains(&i32::from(p.y));
        let mut vertices: Vec<[i16; 2]> = Vec::new();
        let mut centers: Vec<[i16; 2]> = Vec::new();
        let mut indexes: Vec<u16> = Vec::new();

        for i in 0..cx.feature_count() {
            let info = cx.load_feature(i)?;
            for ring_idx in 0..info.ring_count {
                let Some(ring) = cx.feature_ring(ring_idx) else {
                    continue;
                };
                for &p in ring.as_ref() {
                    if !all && !in_tile(p) {
                        continue;
                    }
                    let (x, y) = (p.x.wrapping_mul(2), p.y.wrapping_mul(2));
                    let first = (4 * (vertices.len() / 4 % RANGE_QUADS)) as u16;
                    let quad = [[x, y], [x | 1, y], [x | 1, y | 1], [x, y | 1]];
                    for corner in quad {
                        vertices.push(corner);
                        centers.push([corner[0] >> 1, corner[1] >> 1]);
                    }
                    indexes.extend([0, 1, 2, 0, 3, 2].map(|o| first + o));
                }
            }
            cx.populate_binders(vertices.len())?;
            cx.index_current_feature()?;
        }

        if indexes.is_empty() {
            return Ok(());
        }

        out.add_vertices(bytemuck::cast_slice(&vertices), vertices.len(), size_of::<[i16; 2]>() as u32)?;
        out.add_indexes(&indexes)?;
        let quads = vertices.len() / 4;
        for first in (0..quads).step_by(RANGE_QUADS) {
            out.add_draw_range(DrawRange {
                first_index: (6 * first) as u32,
                index_count: (6 * RANGE_QUADS.min(quads - first)) as u32,
                base_vertex: (4 * first) as i32,
                first_instance: 0,
                instance_count: 1,
            })?;
        }
        out.set_metadata(bytemuck::cast_slice(&centers))?;
        Ok(())
    }

    fn query_radius(&self, geometry: TileGeometry<'_>, evaluated: EvaluatedLayer<'_>) -> f32 {
        let layer_id = evaluated.id();
        let radius = geometry
            .binder_statistics_max_f32(layer_id, SLOT_RADIUS)
            .or_else(|| {
                evaluated.paint_is_constant(SLOT_RADIUS).then(|| evaluated.paint_f32(SLOT_RADIUS).ok()).flatten()
            })
            .unwrap_or(5.0);
        let stroke = geometry
            .binder_statistics_max_f32(layer_id, SLOT_STROKE_WIDTH)
            .or_else(|| {
                evaluated
                    .paint_is_constant(SLOT_STROKE_WIDTH)
                    .then(|| evaluated.paint_f32(SLOT_STROKE_WIDTH).ok())
                    .flatten()
            })
            .unwrap_or(0.0);
        let translate = evaluated.paint_vec2(SLOT_TRANSLATE).unwrap_or_default();
        radius.max(0.0) + 2.0 * stroke.max(0.0) + translate.x.hypot(translate.y)
    }
}

impl LayerInstance for NgonInstance {
    type TileResources = NgonTileResources;

    fn evaluate(&mut self, cx: EvaluateCx<'_>) -> Evaluation {
        let evaluated = cx.evaluated();
        let sized = evaluated.paint_f32_constant_or(SLOT_RADIUS, 1.0).unwrap_or(1.0) > 0.0
            || evaluated.paint_f32_constant_or(SLOT_STROKE_WIDTH, 1.0).unwrap_or(1.0) > 0.0;
        let colored = evaluated.paint_color_constant_or(SLOT_COLOR, Color::BLACK).unwrap_or(Color::BLACK).a > 0.0
            || evaluated.paint_color_constant_or(SLOT_STROKE_COLOR, Color::BLACK).unwrap_or(Color::BLACK).a > 0.0;
        let opaque = evaluated.paint_f32_constant_or(SLOT_OPACITY, 1.0).unwrap_or(1.0) > 0.0
            || evaluated.paint_f32_constant_or(SLOT_STROKE_OPACITY, 1.0).unwrap_or(1.0) > 0.0;
        if sized && colored && opaque {
            Evaluation::passes(RenderPasses::TRANSLUCENT)
        } else {
            Evaluation::passes(RenderPasses::NONE)
        }
    }

    fn create_tile_resources(
        &mut self,
        cx: &mut TileCx<'_>,
        _previous: Option<&mut Self::TileResources>,
    ) -> Result<Option<Self::TileResources>> {
        let tile = cx.tile();
        if !tile.has_data_for_pass(RenderPasses::TRANSLUCENT) {
            return Ok(None);
        }
        let Some(geometry) = tile.geometry() else {
            return Ok(None);
        };
        let vertex_count = geometry.vertex_count(0);
        let index_count = geometry.index_count(0);
        if vertex_count == 0 || index_count == 0 {
            return Ok(None);
        }
        let Some(vertices) = tile.geometry_vertices(0) else {
            return Ok(None);
        };
        let Some(indexes) = tile.geometry_indexes(0) else {
            return Ok(None);
        };
        let evaluated = cx.evaluated();
        let variant = cx.projection_variant();
        let mut res = cx.resources();
        let paint = tile.paint_attributes(&mut res, evaluated);
        let attrs = [VertexAttribute::new("pos", AttributeFormat::Short2, 0)];
        let bindings = [VertexBinding {
            buffer: &vertices,
            stride: size_of::<[i16; 2]>() as u32,
            first_vertex: 0,
            attributes: &attrs,
        }];
        let ranges = geometry.draw_ranges();
        let mesh = res.create_mesh(&MeshDesc {
            program: &self.program,
            projection_variant: variant,
            extra_defines: &[],
            paint_attributes: paint.as_ref(),
            color_mode: ColorMode::AlphaBlended,
            cull_face_mode: CullFaceMode::DISABLED,
            draw_mode: DrawMode::Triangles,
            vertex_bindings: &bindings,
            vertex_count,
            instance_bindings: &[],
            indexes: &indexes,
            ranges: ranges.as_ref(),
            textures: &[],
        })?;
        let ground_heights = res.create_ground_heights()?;
        Ok(Some(NgonTileResources { mesh, ground_heights }))
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, draws: &mut Draws<'_>) {
        let evaluated = cx.evaluated();
        let frame = cx.frame();
        let ground_depth = frame.ground_depth_texture();
        let tile_count = cx.tile_count();

        let mut main = draws.main();
        for idx in 0..tile_count {
            let Some(tile) = cx.tile(idx) else {
                continue;
            };
            if !tile.has_data_for_pass(RenderPasses::TRANSLUCENT) {
                continue;
            }
            let Some(geometry) = tile.geometry() else {
                continue;
            };
            let tile_id = tile.id();
            let draw_id = tile.draw_id();
            let changes = cx.take_tile_changes(tile_id);
            let (Some(tile_res), mut res) = cx.tile_resources_and_allocator(tile_id) else {
                continue;
            };
            if changes.paint()
                && let Some(paint) = tile.paint_attributes(&mut res, evaluated)
            {
                let _ = tile_res.mesh.set_paint(&mut res, &paint);
            }
            let centers = decode_centers(geometry.metadata());
            let _ = tile_res.ground_heights.apply(&tile_res.mesh, &mut res, frame, draw_id, "ground_height", &centers);
            let _ = tile_res.mesh.set_texture(&mut res, self.ground_depth_slot, ground_depth.as_ref());
            if let Ok((draw_ubo, projection)) = ngon_uniforms(evaluated, draw_id, geometry, frame) {
                let _ = main.push_at(
                    &tile_res.mesh,
                    tile_id,
                    &projection,
                    DrawOptions::default(),
                    &[bytemuck::bytes_of(&draw_ubo)],
                );
            }
        }
        if let Ok(props_ubo) = ngon_props(evaluated) {
            let _ = main.set_block(&self.program, "props", bytemuck::bytes_of(&props_ubo));
        }
    }

    fn hit(&self, cx: HitCx<'_>) -> Hit {
        let info = cx.info();
        let evaluated = cx.evaluated();
        let view = cx.view();
        let translate = evaluated.paint_vec2(SLOT_TRANSLATE).unwrap_or_default();
        let anchor = alignment_from_slot(evaluated, SLOT_TRANSLATE_ANCHOR);
        let translated =
            cx.translated_query_geometry(translate, anchor).unwrap_or_else(|_| info.query_geometry.to_vec());

        let shape = Shape {
            corners: corners(cx.eval_paint_f32(SLOT_CORNERS).unwrap_or(5.0)),
            radius: cx.eval_paint_f32(SLOT_RADIUS).unwrap_or(5.0).max(0.0),
            stroke_width: cx.eval_paint_f32(SLOT_STROKE_WIDTH).unwrap_or(0.0).max(0.0),
            rotate: cx.eval_paint_f32(SLOT_ROTATE).unwrap_or(0.0).to_radians(),
        };
        let outer_radius = shape.outer_radius();

        let align_with_map = evaluated.paint_enum(SLOT_PITCH_ALIGNMENT).unwrap_or(1) == 0;
        let viewport_query: Vec<GlamVec2> = if align_with_map {
            translated.iter().map(|p| GlamVec2::new(f32::from(p.x), f32::from(p.y))).collect()
        } else if info.has_ground {
            let height = f64::from(view.info().height);
            info.screen_geometry.iter().map(|p| GlamVec2::new(p.x as f32, (height - p.y) as f32)).collect()
        } else {
            translated
                .iter()
                .filter_map(|p| cx.viewport_point(f64::from(p.x), f64::from(p.y), 0.0))
                .map(|p| GlamVec2::new(p.x, p.y))
                .collect()
        };

        let base_size = outer_radius * if align_with_map { info.pixels_to_tile_units } else { 1.0 };
        let drawn_translation = view.tile_unit_translation(info.tile_id, translate, anchor).unwrap_or_default();
        let pitch_scale = alignment_from_slot(evaluated, SLOT_PITCH_SCALE);
        let pitch_alignment = if align_with_map { Alignment::Map } else { Alignment::Viewport };

        for ring_idx in 0..info.feature_ring_count {
            let Some(ring) = cx.feature_ring(ring_idx) else {
                continue;
            };
            for &point in ring.as_ref() {
                let elevation = cx.ground_height(point);
                let px = f32::from(point.x);
                let py = f32::from(point.y);
                let drawn_x = px + drawn_translation.x;
                let drawn_y = py + drawn_translation.y;

                let plane: Vec<GlamVec2>;
                let query = if align_with_map && info.has_ground {
                    plane = cx
                        .plane_geometry(elevation, translate, anchor)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| GlamVec2::new(f32::from(p.x), f32::from(p.y)))
                        .collect();
                    &plane
                } else {
                    &viewport_query
                };

                let Some(center) = (if align_with_map {
                    Some(GlamVec2::new(px, py))
                } else if info.has_ground {
                    cx.viewport_point(f64::from(drawn_x), f64::from(drawn_y), elevation)
                        .map(|p| GlamVec2::new(p.x, p.y))
                } else {
                    cx.viewport_point(f64::from(px), f64::from(py), 0.0).map(|p| GlamVec2::new(p.x, p.y))
                }) else {
                    continue;
                };

                let size = if align_with_map {
                    base_size * cx.map_aligned_scale_at(f64::from(drawn_x), f64::from(drawn_y)) as f32
                } else {
                    base_size
                };
                let size = cx.pitch_scaled_size(size, point, elevation, pitch_scale, pitch_alignment);
                let outline = shape.outline(center, size, !align_with_map);

                if polygons_intersect(query, &outline) && cx.shows(f64::from(drawn_x), f64::from(drawn_y), elevation) {
                    return Hit::InPlace;
                }
            }
        }
        Hit::Miss
    }
}

/// The corners of a polygon whose `ngon-corners` is `value`.
fn corners(value: f32) -> u32 {
    value.round().clamp(3.0, 360.0) as u32
}

/// A feature's polygon, in pixels.
struct Shape {
    corners: u32,
    radius: f32,
    stroke_width: f32,
    /// Radians clockwise.
    rotate: f32,
}

impl Shape {
    /// The distance from the center to the corners of the stroke's outer
    /// edge, which is as far from each edge of the fill as the stroke is
    /// wide.
    fn outer_radius(&self) -> f32 {
        self.radius + self.stroke_width / (PI / self.corners as f32).cos()
    }

    /// The corners of the stroke's outer edge around `center`, `size` from
    /// it, in a plane whose y goes up for `y_up` and else down. The first
    /// corner is on top, turned by the rotation clockwise.
    fn outline(&self, center: GlamVec2, size: f32, y_up: bool) -> Vec<GlamVec2> {
        let up = if y_up { 1.0 } else { -1.0 };
        (0..self.corners)
            .map(|i| {
                let angle = self.rotate + 2.0 * PI * i as f32 / self.corners as f32;
                center + size * GlamVec2::new(angle.sin(), up * angle.cos())
            })
            .collect()
    }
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

#[cfg(test)]
mod tests {
    use approx::assert_abs_diff_eq;

    use super::*;

    #[test]
    fn a_stroke_is_as_wide_along_each_edge() {
        let square = Shape { corners: 4, radius: 10.0, stroke_width: 2.0, rotate: 0.0 };
        // The outer edge's apothem is the fill's plus the stroke's width.
        let apothem = square.outer_radius() * (PI / 4.0).cos();
        assert_abs_diff_eq!(apothem, 10.0 * (PI / 4.0).cos() + 2.0, epsilon = 1e-4);
    }

    #[test]
    fn the_first_corner_is_on_top_and_corners_turn_clockwise() {
        let center = GlamVec2::new(100.0, 100.0);
        let triangle = Shape { corners: 3, radius: 0.0, stroke_width: 0.0, rotate: 0.0 };
        let down = triangle.outline(center, 20.0, false);
        assert_abs_diff_eq!(down[0], GlamVec2::new(100.0, 80.0), epsilon = 1e-4);
        assert!(down[1].x > 100.0 && down[1].y > 100.0);
        let up = triangle.outline(center, 20.0, true);
        assert_abs_diff_eq!(up[0], GlamVec2::new(100.0, 120.0), epsilon = 1e-4);
        assert!(up[1].x > 100.0 && up[1].y < 100.0);
        let turned = Shape { rotate: PI / 2.0, ..triangle };
        assert_abs_diff_eq!(turned.outline(center, 20.0, false)[0], GlamVec2::new(120.0, 100.0), epsilon = 1e-4);
    }

    #[test]
    fn an_outline_is_not_rounded_to_whole_units() {
        // A point a quarter unit outside a corner misses the polygon, and
        // one a quarter unit inside hits it.
        let square = Shape { corners: 4, radius: 2.0, stroke_width: 0.0, rotate: PI / 4.0 };
        let outline = square.outline(GlamVec2::ZERO, 2.0, false);
        let corner = 2.0 * (PI / 4.0).sin();
        assert!(!polygons_intersect(&[GlamVec2::splat(corner + 0.25)], &outline));
        assert!(polygons_intersect(&[GlamVec2::splat(corner - 0.25)], &outline));
    }
}
