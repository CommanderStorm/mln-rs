//! End-to-end validation of `org.maplibre.ngon` built purely on the C Plugin ABI
//! (`mln_plugin`) and executed against `crates/mln_ngon/render-tests/manifest.json`
//! both directly (`tile_worker_codec = 0`) and across the tile-worker wire codec
//! (`tile_worker_codec = 2`).

mod common;

use core::f32::consts::PI;
use core::mem::offset_of;
use std::path::Path;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use mln_plugin::{
    Alignment, AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind, Color,
    ColorMode, CullFaceMode, DrawMode, DrawOptions, DrawRange, Draws, EvaluateCx, EvaluatedLayer, Evaluation, Frame,
    GlslEsSource, GlslSource, GroundHeights, Hit, HitCx, LayerDesc, LayerInput, LayerInstance, LayerPlugin, MapMode,
    Mesh, MeshDesc, MslSource, PointI16, PrepareCx, Program, ProgramDesc, ProjectionMode, ProjectionUbo,
    PropertyDefault, PropertyDesc, RegistryBuilder, RenderPasses, Result, ShaderStages, TerrainMode, TextureDesc,
    TextureRead, TileBuildCx, TileCx, TileGeometry, TileGeometryBuilder, TileId, TileOrder, TileTransform, Variants,
    Vec2, VertexAttribute, VertexBinding, WgslSource,
};

// ---------------------------------------------------------------------------
// Paint property slots
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Shader uniform / storage blocks
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct NgonDrawableUbo {
    matrix: [f32; 16],
    extrude_scale: [f32; 2],
    radius_t: f32,
    corners_t: f32,
    rotate_t: f32,
    color_t: f32,
    blur_t: f32,
    opacity_t: f32,
    stroke_width_t: f32,
    stroke_color_t: f32,
    stroke_opacity_t: f32,
    globe_extrude_scale: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct NgonEvaluatedPropsUbo {
    color: [f32; 4],
    stroke_color: [f32; 4],
    radius: f32,
    corners: f32,
    rotate: f32,
    blur: f32,
    opacity: f32,
    stroke_width: f32,
    stroke_opacity: f32,
    scale_with_map: i32,
    pitch_with_map: i32,
    pad1: f32,
    pad2: f32,
    pad3: f32,
}

fn build_ngon_program() -> Result<Program> {
    let drawable_members = [
        BlockMember::new("matrix", BlockMemberType::Mat4, offset_of!(NgonDrawableUbo, matrix) as u32),
        BlockMember::new("extrude_scale", BlockMemberType::Vec2, offset_of!(NgonDrawableUbo, extrude_scale) as u32),
        BlockMember::new("radius_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, radius_t) as u32),
        BlockMember::new("corners_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, corners_t) as u32),
        BlockMember::new("rotate_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, rotate_t) as u32),
        BlockMember::new("color_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, color_t) as u32),
        BlockMember::new("blur_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, blur_t) as u32),
        BlockMember::new("opacity_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, opacity_t) as u32),
        BlockMember::new("stroke_width_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, stroke_width_t) as u32),
        BlockMember::new("stroke_color_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, stroke_color_t) as u32),
        BlockMember::new(
            "stroke_opacity_t",
            BlockMemberType::Float,
            offset_of!(NgonDrawableUbo, stroke_opacity_t) as u32,
        ),
        BlockMember::new(
            "globe_extrude_scale",
            BlockMemberType::Float,
            offset_of!(NgonDrawableUbo, globe_extrude_scale) as u32,
        ),
    ];
    let props_members = [
        BlockMember::new("color", BlockMemberType::Vec4, offset_of!(NgonEvaluatedPropsUbo, color) as u32),
        BlockMember::new("stroke_color", BlockMemberType::Vec4, offset_of!(NgonEvaluatedPropsUbo, stroke_color) as u32),
        BlockMember::new("radius", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, radius) as u32),
        BlockMember::new("corners", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, corners) as u32),
        BlockMember::new("rotate", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, rotate) as u32),
        BlockMember::new("blur", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, blur) as u32),
        BlockMember::new("opacity", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, opacity) as u32),
        BlockMember::new(
            "stroke_width",
            BlockMemberType::Float,
            offset_of!(NgonEvaluatedPropsUbo, stroke_width) as u32,
        ),
        BlockMember::new(
            "stroke_opacity",
            BlockMemberType::Float,
            offset_of!(NgonEvaluatedPropsUbo, stroke_opacity) as u32,
        ),
        BlockMember::new(
            "scale_with_map",
            BlockMemberType::Int,
            offset_of!(NgonEvaluatedPropsUbo, scale_with_map) as u32,
        ),
        BlockMember::new(
            "pitch_with_map",
            BlockMemberType::Int,
            offset_of!(NgonEvaluatedPropsUbo, pitch_with_map) as u32,
        ),
        BlockMember::new("pad1", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, pad1) as u32),
        BlockMember::new("pad2", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, pad2) as u32),
        BlockMember::new("pad3", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, pad3) as u32),
    ];

    let buffers = [
        BufferDesc {
            name: "drawableVector",
            kind: BufferKind::Storage,
            slot: 0,
            stages: ShaderStages::Vertex,
            variants: Variants::All,
            block: Some(BlockDesc {
                name: "NgonDrawableUBO",
                byte_size: size_of::<NgonDrawableUbo>() as u32,
                members: &drawable_members,
            }),
            storage_stride: size_of::<NgonDrawableUbo>() as u32,
        },
        BufferDesc {
            name: "props",
            kind: BufferKind::Uniform,
            slot: 0,
            stages: ShaderStages::Both,
            variants: Variants::All,
            block: Some(BlockDesc {
                name: "NgonEvaluatedPropsUBO",
                byte_size: size_of::<NgonEvaluatedPropsUbo>() as u32,
                members: &props_members,
            }),
            storage_stride: 0,
        },
    ];
    let attributes = [
        AttributeDesc::new("pos", AttributeFormat::Short2),
        AttributeDesc::new("radius", AttributeFormat::Float2),
        AttributeDesc::new("corners", AttributeFormat::Float2),
        AttributeDesc::new("rotate", AttributeFormat::Float2),
        AttributeDesc::new("color", AttributeFormat::Float4),
        AttributeDesc::new("blur", AttributeFormat::Float2),
        AttributeDesc::new("opacity", AttributeFormat::Float2),
        AttributeDesc::new("stroke_width", AttributeFormat::Float2),
        AttributeDesc::new("stroke_color", AttributeFormat::Float4),
        AttributeDesc::new("stroke_opacity", AttributeFormat::Float2),
        AttributeDesc::standing("ground_height", AttributeFormat::Float),
    ];
    let textures = [
        TextureDesc::UNUSED,
        TextureDesc {
            name: "ground_depth",
            read: TextureRead::Texels,
            stages: ShaderStages::Vertex,
            variants: Variants::Standing,
        },
    ];
    let properties =
        ["radius", "corners", "rotate", "color", "blur", "opacity", "stroke_width", "stroke_color", "stroke_opacity"];

    let wgsl_vert = format!("{}{NGON_WGSL_VERTEX}", common::GROUND_VISIBILITY_WGSL);
    let msl_src = format!("{}{NGON_MSL_SOURCE}", common::GROUND_VISIBILITY_MSL);
    let glsl_vert = format!("{}{NGON_GLSL_VERTEX}", common::GROUND_VISIBILITY_GLSL);
    let highp_samplers = ["ground_depth"];

    Program::create(&ProgramDesc {
        name: "NgonShader",
        buffers: &buffers,
        paint_params: Some(ShaderStages::Vertex),
        projection: ProjectionMode::PerDraw,
        attributes: &attributes,
        instance_attributes: &[],
        textures: &textures,
        properties: &properties,
        wgsl: Some(WgslSource { vertex: &wgsl_vert, fragment: NGON_WGSL_FRAGMENT, prelude: NGON_WGSL_PRELUDE }),
        msl: Some(MslSource {
            vertex_main_function: "vertexMain",
            fragment_main_function: "fragmentMain",
            source: &msl_src,
            fast_math: true,
        }),
        glsl: Some(GlslSource { vertex: &glsl_vert, fragment: NGON_GLSL_FRAGMENT }),
        glsl_es: Some(GlslEsSource {
            vertex: &glsl_vert,
            fragment: NGON_GLSL_FRAGMENT,
            member_precisions: &[],
            attribute_precisions: &[],
            highp_samplers: &highp_samplers,
        }),
    })
}

// ---------------------------------------------------------------------------
// LayerPlugin & LayerInstance implementation
// ---------------------------------------------------------------------------

struct NgonPlugin {
    program: Arc<Program>,
    ground_depth_slot: u32,
}

impl NgonPlugin {
    fn new() -> Result<Self> {
        let program = Arc::new(build_ngon_program()?);
        let ground_depth_slot = program.texture_slot("ground_depth")?;
        Ok(Self { program, ground_depth_slot })
    }
}

struct NgonInstance {
    program: Arc<Program>,
    ground_depth_slot: u32,
}

struct NgonTileResources {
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
            name: "org.maplibre.ngon",
            input: LayerInput::GeometryTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::StandsHidingBehindGround,
            is_volume: false,
            properties: NGON_PROPERTIES,
        }
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        Ok(NgonInstance { program: Arc::clone(&self.program), ground_depth_slot: self.ground_depth_slot })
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
                for &p in ring {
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
            indexes: Some(&indexes),
            ranges: geometry.draw_ranges(),
            textures: &[],
        })?;
        Ok(Some(NgonTileResources { mesh, ground_heights: GroundHeights::new() }))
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

        let corners_val = cx.eval_paint_f32(SLOT_CORNERS).unwrap_or(5.0).round().clamp(3.0, 360.0) as u32;
        let radius = cx.eval_paint_f32(SLOT_RADIUS).unwrap_or(5.0).max(0.0);
        let stroke_width = cx.eval_paint_f32(SLOT_STROKE_WIDTH).unwrap_or(0.0).max(0.0);
        let rotate = cx.eval_paint_f32(SLOT_ROTATE).unwrap_or(0.0).to_radians();
        let outer_radius = radius + stroke_width / (PI / corners_val as f32).cos();

        let align_with_map = evaluated.paint_enum(SLOT_PITCH_ALIGNMENT).unwrap_or(1) == 0;
        let viewport_query: Vec<Vec2> = if align_with_map {
            translated.iter().map(|p| Vec2::new(f32::from(p.x), f32::from(p.y))).collect()
        } else if info.has_ground {
            let height = f64::from(view.info().height);
            info.screen_geometry.iter().map(|p| Vec2::new(p.x as f32, (height - p.y) as f32)).collect()
        } else {
            translated.iter().filter_map(|p| cx.viewport_point(f64::from(p.x), f64::from(p.y), 0.0)).collect()
        };

        let base_size = outer_radius * if align_with_map { info.pixels_to_tile_units } else { 1.0 };
        let drawn_translation = view.tile_unit_translation(info.tile_id, translate, anchor).unwrap_or_default();
        let pitch_scale = alignment_from_slot(evaluated, SLOT_PITCH_SCALE);
        let pitch_alignment = if align_with_map { Alignment::Map } else { Alignment::Viewport };

        for ring_idx in 0..info.feature_ring_count {
            let Some(ring) = cx.feature_ring(ring_idx) else {
                continue;
            };
            for &point in ring {
                let elevation = cx.ground_height(point);
                let px = f32::from(point.x);
                let py = f32::from(point.y);
                let drawn_x = px + drawn_translation.x;
                let drawn_y = py + drawn_translation.y;

                let plane: Vec<Vec2>;
                let query = if align_with_map && info.has_ground {
                    plane = cx
                        .plane_geometry(elevation, translate, anchor)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| Vec2::new(f32::from(p.x), f32::from(p.y)))
                        .collect();
                    &plane
                } else {
                    &viewport_query
                };

                let Some(center) = (if align_with_map {
                    Some(Vec2::new(px, py))
                } else if info.has_ground {
                    cx.viewport_point(f64::from(drawn_x), f64::from(drawn_y), elevation)
                } else {
                    cx.viewport_point(f64::from(px), f64::from(py), 0.0)
                }) else {
                    continue;
                };

                let size = if align_with_map {
                    base_size * cx.map_aligned_scale_at(f64::from(drawn_x), f64::from(drawn_y)) as f32
                } else {
                    base_size
                };
                let size = cx.pitch_scaled_size(size, point, elevation, pitch_scale, pitch_alignment);
                let up = if align_with_map { -1.0 } else { 1.0 };
                let outline: Vec<Vec2> = (0..corners_val)
                    .map(|i| {
                        let angle = rotate + 2.0 * PI * i as f32 / corners_val as f32;
                        Vec2::new(center.x + size * angle.sin(), center.y + size * up * angle.cos())
                    })
                    .collect();

                if common::polygons_intersect(query, &outline)
                    && cx.shows(f64::from(drawn_x), f64::from(drawn_y), elevation)
                {
                    return Hit::InPlace;
                }
            }
        }
        Hit::Miss
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

fn run_ngon_render_suite(tile_worker_codec: usize) {
    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder.register_layer(NgonPlugin::new().expect("ngon program")).expect("register ngon plugin");
    let registry = builder.build().expect("build registry");
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("resolve registry handle");
    let engine_registry = extracted.registry();

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").to_owned());
    let manifest = Path::new(&manifest_dir).join("../mln_ngon/render-tests/manifest.json");
    let output = tempfile::tempdir().expect("tempdir");
    let mut arguments = render_test::Arguments::new(manifest, output.path().to_path_buf());
    arguments.tile_worker_codec = tile_worker_codec;
    let summary =
        render_test::run(&arguments, Some(render_test::map::factory(engine_registry))).expect("render-test run");
    assert!(
        summary.passed(),
        "C-ABI ngon render tests failed (tile_worker_codec={tile_worker_codec}): {:?}",
        summary.statistics
    );
    assert!(!summary.results.is_empty(), "expected ngon render tests to run");
}

#[test]
fn ngon_render_tests_via_c_plugin_abi() {
    for tile_worker_codec in [0, 2] {
        run_ngon_render_suite(tile_worker_codec);
    }
}

// ---------------------------------------------------------------------------
// Shader sources (WGSL, MSL, GLSL / GLSL ES)
// ---------------------------------------------------------------------------

const NGON_WGSL_PRELUDE: &str = r"
const NGON_PI: f32 = 3.141592653589793;

fn ngon_corners(corners: f32) -> f32 {
    return clamp(floor(corners + 0.5), 3.0, 360.0);
}
";

const NGON_WGSL_VERTEX: &str = r"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
#ifndef HAS_UNIFORM_u_radius
    @location(1) radius: f32,
#endif
#ifndef HAS_UNIFORM_u_corners
    @location(2) corners: f32,
#endif
#ifndef HAS_UNIFORM_u_rotate
    @location(3) rotate: f32,
#endif
#ifndef HAS_UNIFORM_u_color
    @location(4) color: vec4<f32>,
#endif
#ifndef HAS_UNIFORM_u_blur
    @location(5) blur: f32,
#endif
#ifndef HAS_UNIFORM_u_opacity
    @location(6) opacity: f32,
#endif
#ifndef HAS_UNIFORM_u_stroke_width
    @location(7) stroke_width: f32,
#endif
#ifndef HAS_UNIFORM_u_stroke_color
    @location(8) stroke_color: vec4<f32>,
#endif
#ifndef HAS_UNIFORM_u_stroke_opacity
    @location(9) stroke_opacity: f32,
#endif
#ifdef TERRAIN
    @location(10) visibility: f32,
#endif
};

@vertex
fn main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;

    let drawable = drawableVector[globalIndex.value];
    let scale_with_map = props.scale_with_map != 0;
    let pitch_with_map = props.pitch_with_map != 0;

#ifdef HAS_UNIFORM_u_radius
    let radius = props.radius;
#else
    let radius = unpack_mix_float(in.radius, drawable.radius_t);
    out.radius = radius;
#endif
#ifdef HAS_UNIFORM_u_corners
    let corners = props.corners;
#else
    let corners = unpack_mix_float(in.corners, drawable.corners_t);
    out.corners = corners;
#endif
#ifdef HAS_UNIFORM_u_rotate
    let rotate = props.rotate;
#else
    let rotate = unpack_mix_float(in.rotate, drawable.rotate_t);
    out.rotate = rotate;
#endif
#ifdef HAS_UNIFORM_u_color
    let color = props.color;
#else
    let color = unpack_mix_color(in.color, drawable.color_t);
    out.color = color;
#endif
#ifdef HAS_UNIFORM_u_blur
    let blur = props.blur;
#else
    let blur = unpack_mix_float(in.blur, drawable.blur_t);
    out.blur = blur;
#endif
#ifdef HAS_UNIFORM_u_opacity
    let opacity = props.opacity;
#else
    let opacity = unpack_mix_float(in.opacity, drawable.opacity_t);
    out.opacity = opacity;
#endif
#ifdef HAS_UNIFORM_u_stroke_width
    let stroke_width = props.stroke_width;
#else
    let stroke_width = unpack_mix_float(in.stroke_width, drawable.stroke_width_t);
    out.stroke_width = stroke_width;
#endif
#ifdef HAS_UNIFORM_u_stroke_color
    let stroke_color = props.stroke_color;
#else
    let stroke_color = unpack_mix_color(in.stroke_color, drawable.stroke_color_t);
    out.stroke_color = stroke_color;
#endif
#ifdef HAS_UNIFORM_u_stroke_opacity
    let stroke_opacity = props.stroke_opacity;
#else
    let stroke_opacity = unpack_mix_float(in.stroke_opacity, drawable.stroke_opacity_t);
    out.stroke_opacity = stroke_opacity;
#endif

    let pos_f = vec2<f32>(f32(in.pos.x), f32(in.pos.y));
    let extrude = glMod2v(pos_f, vec2<f32>(2.0, 2.0)) * 2.0 - vec2<f32>(1.0, 1.0);
    let scaled_extrude = extrude * drawable.extrude_scale;
    let center = floor(pos_f * 0.5);

    let size = max(radius, 0.0) + max(stroke_width, 0.0) / cos(NGON_PI / ngon_corners(corners));

    let projection = projectionVector[globalIndex.value];
#ifdef TERRAIN
    let ele = in.ground_height;
    let view_height = paintParams.world_size.y / paintParams.pixel_ratio;
#ifdef PROJECTION_GLOBE
    out.visibility = ground_visibility(projectTileWithElevation(center, ele, projection), view_height);
#else
    out.visibility = ground_visibility(drawable.matrix * vec4<f32>(center, ele, 1.0), view_height);
#endif
#else
    let ele = 0.0;
#endif
    var position: vec4<f32>;
    if (pitch_with_map) {
#ifdef PROJECTION_GLOBE
        let center_vector = projectToSphere(center + projection.translate, vec2<f32>(0.0, 0.0), projection);
        var angle_scale = drawable.globe_extrude_scale;
#endif
        var corner_position = center;
        if (scale_with_map) {
            corner_position += scaled_extrude * size;
#ifdef PROJECTION_GLOBE
            angle_scale *= size;
#endif
        } else {
#ifdef PROJECTION_GLOBE
            let projected_center = interpolateProjection(center, center_vector, ele, projection);
            angle_scale *= size * (projected_center.w / paintParams.camera_to_center_distance);
#else
            let projected_center = drawable.matrix * vec4<f32>(center, ele, 1.0);
#endif
            corner_position += scaled_extrude * size * (projected_center.w / paintParams.camera_to_center_distance);
        }
#ifdef PROJECTION_GLOBE
        let corner_vector = globeRotateVector(center_vector, extrude * angle_scale, projection);
        position = interpolateProjection(corner_position, corner_vector, ele, projection);
#else
        position = drawable.matrix * vec4<f32>(corner_position, ele, 1.0);
#endif
    } else {
#ifdef PROJECTION_GLOBE
        position = projectTileWithElevation(center, ele, projection);
        if (position.z / position.w > 1.0) {
            position.x = 10000.0;
            position.y = 10000.0;
        }
#else
        position = drawable.matrix * vec4<f32>(center, ele, 1.0);
#endif
        var factor = position.w;
        if (scale_with_map) {
            factor = paintParams.camera_to_center_distance;
        }
        let delta = scaled_extrude * size * factor;
        position = vec4<f32>(position.x + delta.x, position.y + delta.y, position.z, position.w);
    }

    out.position = position;
    out.local = extrude * size;
    return out;
}
";

const NGON_WGSL_FRAGMENT: &str = r"
struct FragmentInput {
    @location(0) local: vec2<f32>,
#ifndef HAS_UNIFORM_u_radius
    @location(1) radius: f32,
#endif
#ifndef HAS_UNIFORM_u_corners
    @location(2) corners: f32,
#endif
#ifndef HAS_UNIFORM_u_rotate
    @location(3) rotate: f32,
#endif
#ifndef HAS_UNIFORM_u_color
    @location(4) color: vec4<f32>,
#endif
#ifndef HAS_UNIFORM_u_blur
    @location(5) blur: f32,
#endif
#ifndef HAS_UNIFORM_u_opacity
    @location(6) opacity: f32,
#endif
#ifndef HAS_UNIFORM_u_stroke_width
    @location(7) stroke_width: f32,
#endif
#ifndef HAS_UNIFORM_u_stroke_color
    @location(8) stroke_color: vec4<f32>,
#endif
#ifndef HAS_UNIFORM_u_stroke_opacity
    @location(9) stroke_opacity: f32,
#endif
#ifdef TERRAIN
    @location(10) visibility: f32,
#endif
};

@fragment
fn main(in: FragmentInput) -> @location(0) vec4<f32> {
#ifdef HAS_UNIFORM_u_radius
    let radius = props.radius;
#else
    let radius = in.radius;
#endif
#ifdef HAS_UNIFORM_u_corners
    let corners = props.corners;
#else
    let corners = in.corners;
#endif
#ifdef HAS_UNIFORM_u_rotate
    let rotate = props.rotate;
#else
    let rotate = in.rotate;
#endif
#ifdef HAS_UNIFORM_u_color
    let color = props.color;
#else
    let color = in.color;
#endif
#ifdef HAS_UNIFORM_u_blur
    let blur = props.blur;
#else
    let blur = in.blur;
#endif
#ifdef HAS_UNIFORM_u_opacity
    let opacity = props.opacity;
#else
    let opacity = in.opacity;
#endif
#ifdef HAS_UNIFORM_u_stroke_width
    let stroke_width = props.stroke_width;
#else
    let stroke_width = in.stroke_width;
#endif
#ifdef HAS_UNIFORM_u_stroke_color
    let stroke_color = props.stroke_color;
#else
    let stroke_color = in.stroke_color;
#endif
#ifdef HAS_UNIFORM_u_stroke_opacity
    let stroke_opacity = props.stroke_opacity;
#else
    let stroke_opacity = in.stroke_opacity;
#endif

    let sector = 2.0 * NGON_PI / ngon_corners(corners);

    let angle = select(0.0, atan2(in.local.x, -in.local.y), dot(in.local, in.local) > 0.0) - rotate * NGON_PI / 180.0;
    let normal = (floor(angle / sector) + 0.5) * sector;
    let along = length(in.local) * cos(angle - normal);

    let stroke = max(stroke_width, 0.0);
    let fill_edge = max(radius, 0.0) * cos(sector * 0.5);
    let outer_edge = fill_edge + stroke;
    let fade = max(blur * outer_edge, fwidth(along));
    let coverage = 1.0 - smoothstep(-fade, 0.0, along - outer_edge);
    let stroke_t = select(smoothstep(-fade, 0.0, along - fill_edge), 0.0, stroke < 0.01);

    let final_color = coverage * mix(color * opacity, stroke_color * stroke_opacity, stroke_t);
#ifdef TERRAIN
    return final_color * in.visibility;
#else
    return final_color;
#endif
}
";

const NGON_MSL_SOURCE: &str = r"
constant float NGON_PI = 3.141592653589793;

float ngon_corners(float corners) {
    return clamp(floor(corners + 0.5), 3.0, 360.0);
}

struct FragmentStage {
    float4 position [[position, invariant]];
    float2 local;
#if !defined(HAS_UNIFORM_u_radius)
    float radius;
#endif
#if !defined(HAS_UNIFORM_u_corners)
    float corners;
#endif
#if !defined(HAS_UNIFORM_u_rotate)
    float rotate;
#endif
#if !defined(HAS_UNIFORM_u_color)
    float4 color;
#endif
#if !defined(HAS_UNIFORM_u_blur)
    float blur;
#endif
#if !defined(HAS_UNIFORM_u_opacity)
    float opacity;
#endif
#if !defined(HAS_UNIFORM_u_stroke_width)
    float stroke_width;
#endif
#if !defined(HAS_UNIFORM_u_stroke_color)
    float4 stroke_color;
#endif
#if !defined(HAS_UNIFORM_u_stroke_opacity)
    float stroke_opacity;
#endif
#if defined(TERRAIN)
    float visibility;
#endif
};

FragmentStage vertex vertexMain(thread const VertexStage vertx [[stage_in]] MLN_VERTEX_BINDINGS) {
    device const NgonDrawableUBO& drawable = drawableVector[uboIndex];

#if defined(HAS_UNIFORM_u_radius)
    const float radius = props.radius;
#else
    const float radius = unpack_mix_float(vertx.radius, drawable.radius_t);
#endif
#if defined(HAS_UNIFORM_u_corners)
    const float corners = props.corners;
#else
    const float corners = unpack_mix_float(vertx.corners, drawable.corners_t);
#endif
#if defined(HAS_UNIFORM_u_rotate)
    const float rotate = props.rotate;
#else
    const float rotate = unpack_mix_float(vertx.rotate, drawable.rotate_t);
#endif
#if defined(HAS_UNIFORM_u_color)
    const float4 color = props.color;
#else
    const float4 color = unpack_mix_color(vertx.color, drawable.color_t);
#endif
#if defined(HAS_UNIFORM_u_blur)
    const float blur = props.blur;
#else
    const float blur = unpack_mix_float(vertx.blur, drawable.blur_t);
#endif
#if defined(HAS_UNIFORM_u_opacity)
    const float opacity = props.opacity;
#else
    const float opacity = unpack_mix_float(vertx.opacity, drawable.opacity_t);
#endif
#if defined(HAS_UNIFORM_u_stroke_width)
    const float stroke_width = props.stroke_width;
#else
    const float stroke_width = unpack_mix_float(vertx.stroke_width, drawable.stroke_width_t);
#endif
#if defined(HAS_UNIFORM_u_stroke_color)
    const float4 stroke_color = props.stroke_color;
#else
    const float4 stroke_color = unpack_mix_color(vertx.stroke_color, drawable.stroke_color_t);
#endif
#if defined(HAS_UNIFORM_u_stroke_opacity)
    const float stroke_opacity = props.stroke_opacity;
#else
    const float stroke_opacity = unpack_mix_float(vertx.stroke_opacity, drawable.stroke_opacity_t);
#endif

    const float2 extrude = glMod(float2(vertx.pos), 2.0) * 2.0 - 1.0;
    const float2 scaled_extrude = extrude * drawable.extrude_scale;
    const float2 center = floor(float2(vertx.pos) * 0.5);

    const float size = max(radius, 0.0) + max(stroke_width, 0.0) / cos(NGON_PI / ngon_corners(corners));

    device const ProjectionUBO& projection = projectionVector[uboIndex];
#if defined(TERRAIN)
    const float ele = vertx.ground_height;
    const float view_height = paintParams.world_size.y / paintParams.pixel_ratio;
#if defined(PROJECTION_GLOBE)
    const float visibility = ground_visibility(projectTileWithElevation(center, ele, projection), view_height, ground_depth);
#else
    const float visibility = ground_visibility(drawable.matrix * float4(center, ele, 1), view_height, ground_depth);
#endif
#else
    const float ele = 0.0;
#endif

    float4 position;
    if (props.pitch_with_map) {
#if defined(PROJECTION_GLOBE)
        const float3 center_vector = projectToSphere(center + projection.translate, float2(0.0, 0.0), projection);
        float angle_scale = drawable.globe_extrude_scale;
#endif
        float2 corner_position = center;
        if (props.scale_with_map) {
            corner_position += scaled_extrude * size;
#if defined(PROJECTION_GLOBE)
            angle_scale *= size;
#endif
        } else {
#if defined(PROJECTION_GLOBE)
            const float4 projected_center = interpolateProjection(center, center_vector, ele, projection);
            angle_scale *= size * (projected_center.w / paintParams.camera_to_center_distance);
#else
            const float4 projected_center = drawable.matrix * float4(center, ele, 1);
#endif
            corner_position += scaled_extrude * size * (projected_center.w / paintParams.camera_to_center_distance);
        }
#if defined(PROJECTION_GLOBE)
        const float3 corner_vector = globeRotateVector(center_vector, extrude * angle_scale, projection);
        position = interpolateProjection(corner_position, corner_vector, ele, projection);
#else
        position = drawable.matrix * float4(corner_position, ele, 1);
#endif
    } else {
#if defined(PROJECTION_GLOBE)
        position = projectTileWithElevation(center, ele, projection);
        if (position.z / position.w > 1.0) {
            position.xy = float2(10000.0);
        }
#else
        position = drawable.matrix * float4(center, ele, 1);
#endif
        const float factor = props.scale_with_map ? paintParams.camera_to_center_distance : position.w;
        position.xy += scaled_extrude * size * factor;
    }

    return {
        .position = position,
        .local = extrude * size,
#if !defined(HAS_UNIFORM_u_radius)
        .radius = radius,
#endif
#if !defined(HAS_UNIFORM_u_corners)
        .corners = corners,
#endif
#if !defined(HAS_UNIFORM_u_rotate)
        .rotate = rotate,
#endif
#if !defined(HAS_UNIFORM_u_color)
        .color = color,
#endif
#if !defined(HAS_UNIFORM_u_blur)
        .blur = blur,
#endif
#if !defined(HAS_UNIFORM_u_opacity)
        .opacity = opacity,
#endif
#if !defined(HAS_UNIFORM_u_stroke_width)
        .stroke_width = stroke_width,
#endif
#if !defined(HAS_UNIFORM_u_stroke_color)
        .stroke_color = stroke_color,
#endif
#if !defined(HAS_UNIFORM_u_stroke_opacity)
        .stroke_opacity = stroke_opacity,
#endif
#if defined(TERRAIN)
        .visibility = visibility,
#endif
    };
}

half4 fragment fragmentMain(FragmentStage in [[stage_in]] MLN_FRAGMENT_BINDINGS) {
#if defined(HAS_UNIFORM_u_radius)
    const float radius = props.radius;
#else
    const float radius = in.radius;
#endif
#if defined(HAS_UNIFORM_u_corners)
    const float corners = props.corners;
#else
    const float corners = in.corners;
#endif
#if defined(HAS_UNIFORM_u_rotate)
    const float rotate = props.rotate;
#else
    const float rotate = in.rotate;
#endif
#if defined(HAS_UNIFORM_u_color)
    const float4 color = props.color;
#else
    const float4 color = in.color;
#endif
#if defined(HAS_UNIFORM_u_blur)
    const float blur = props.blur;
#else
    const float blur = in.blur;
#endif
#if defined(HAS_UNIFORM_u_opacity)
    const float opacity = props.opacity;
#else
    const float opacity = in.opacity;
#endif
#if defined(HAS_UNIFORM_u_stroke_width)
    const float stroke_width = props.stroke_width;
#else
    const float stroke_width = in.stroke_width;
#endif
#if defined(HAS_UNIFORM_u_stroke_color)
    const float4 stroke_color = props.stroke_color;
#else
    const float4 stroke_color = in.stroke_color;
#endif
#if defined(HAS_UNIFORM_u_stroke_opacity)
    const float stroke_opacity = props.stroke_opacity;
#else
    const float stroke_opacity = in.stroke_opacity;
#endif

    const float sector = 2.0 * NGON_PI / ngon_corners(corners);

    const float angle = (dot(in.local, in.local) > 0.0 ? atan2(in.local.x, -in.local.y) : 0.0) - rotate * NGON_PI / 180.0;
    const float normal = (floor(angle / sector) + 0.5) * sector;
    const float along = length(in.local) * cos(angle - normal);

    const float stroke = max(stroke_width, 0.0);
    const float fill_edge = max(radius, 0.0) * cos(sector * 0.5);
    const float outer_edge = fill_edge + stroke;
    const float fade = max(blur * outer_edge, fwidth(along));
    const float coverage = 1.0 - smoothstep(-fade, 0.0, along - outer_edge);
    const float stroke_t = stroke < 0.01 ? 0.0 : smoothstep(-fade, 0.0, along - fill_edge);

    float4 color_out = coverage * mix(color * opacity, stroke_color * stroke_opacity, stroke_t);
#if defined(TERRAIN)
    color_out *= in.visibility;
#endif
    return half4(color_out);
}
";

const NGON_GLSL_VERTEX: &str = r"
const highp float NGON_PI = 3.141592653589793;

highp float ngon_corners(highp float corners) {
    return clamp(floor(corners + 0.5), 3.0, 360.0);
}

MLN_LOC(0) out highp vec2 v_local;
#if !defined(HAS_UNIFORM_u_radius)
MLN_LOC(1) out highp float v_radius;
#endif
#if !defined(HAS_UNIFORM_u_corners)
MLN_LOC(2) out highp float v_corners;
#endif
#if !defined(HAS_UNIFORM_u_rotate)
MLN_LOC(3) out highp float v_rotate;
#endif
#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(4) out highp vec4 v_color;
#endif
#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(5) out highp float v_blur;
#endif
#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(6) out highp float v_opacity;
#endif
#if !defined(HAS_UNIFORM_u_stroke_width)
MLN_LOC(7) out highp float v_stroke_width;
#endif
#if !defined(HAS_UNIFORM_u_stroke_color)
MLN_LOC(8) out highp vec4 v_stroke_color;
#endif
#if !defined(HAS_UNIFORM_u_stroke_opacity)
MLN_LOC(9) out highp float v_stroke_opacity;
#endif
#ifdef TERRAIN
MLN_LOC(10) out highp float v_visibility;
#endif

void main() {
#if defined(HAS_UNIFORM_u_radius)
    highp float radius = props.radius;
#else
    highp float radius = unpack_mix_float(a_radius, MLN_ELEM(drawableVector).radius_t);
    v_radius = radius;
#endif
#if defined(HAS_UNIFORM_u_corners)
    highp float corners = props.corners;
#else
    highp float corners = unpack_mix_float(a_corners, MLN_ELEM(drawableVector).corners_t);
    v_corners = corners;
#endif
#if defined(HAS_UNIFORM_u_rotate)
    highp float rotate = props.rotate;
#else
    highp float rotate = unpack_mix_float(a_rotate, MLN_ELEM(drawableVector).rotate_t);
    v_rotate = rotate;
#endif
#if defined(HAS_UNIFORM_u_color)
    highp vec4 color = props.color;
#else
    highp vec4 color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
    v_color = color;
#endif
#if defined(HAS_UNIFORM_u_blur)
    highp float blur = props.blur;
#else
    highp float blur = unpack_mix_float(a_blur, MLN_ELEM(drawableVector).blur_t);
    v_blur = blur;
#endif
#if defined(HAS_UNIFORM_u_opacity)
    highp float opacity = props.opacity;
#else
    highp float opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
    v_opacity = opacity;
#endif
#if defined(HAS_UNIFORM_u_stroke_width)
    highp float stroke_width = props.stroke_width;
#else
    highp float stroke_width = unpack_mix_float(a_stroke_width, MLN_ELEM(drawableVector).stroke_width_t);
    v_stroke_width = stroke_width;
#endif
#if defined(HAS_UNIFORM_u_stroke_color)
    highp vec4 stroke_color = props.stroke_color;
#else
    highp vec4 stroke_color = unpack_mix_color(a_stroke_color, MLN_ELEM(drawableVector).stroke_color_t);
    v_stroke_color = stroke_color;
#endif
#if defined(HAS_UNIFORM_u_stroke_opacity)
    highp float stroke_opacity = props.stroke_opacity;
#else
    highp float stroke_opacity = unpack_mix_float(a_stroke_opacity, MLN_ELEM(drawableVector).stroke_opacity_t);
    v_stroke_opacity = stroke_opacity;
#endif

    vec2 pos = vec2(a_pos);
    vec2 extrude = mod(pos, 2.0) * 2.0 - 1.0;
    vec2 scaled_extrude = extrude * MLN_ELEM(drawableVector).extrude_scale;
    vec2 center = floor(pos * 0.5);

    highp float size = max(radius, 0.0) + max(stroke_width, 0.0) / cos(NGON_PI / ngon_corners(corners));

#ifdef TERRAIN
    highp float ele = a_ground_height;
    highp float view_height = paintParams.world_size.y / paintParams.pixel_ratio;
#ifdef PROJECTION_GLOBE
    v_visibility = ground_visibility(projectTileWithElevation(center, ele), view_height);
#else
    v_visibility = ground_visibility(MLN_ELEM(drawableVector).matrix * vec4(center, ele, 1.0), view_height);
#endif
#else
    highp float ele = 0.0;
#endif
    if (props.pitch_with_map != 0) {
#ifdef PROJECTION_GLOBE
        vec3 center_vector = projectToSphere(center + MLN_PROJECTION.translate, vec2(0.0, 0.0));
        float angle_scale = MLN_ELEM(drawableVector).globe_extrude_scale;
#endif
        vec2 corner_position = center;
        if (props.scale_with_map != 0) {
            corner_position += scaled_extrude * size;
#ifdef PROJECTION_GLOBE
            angle_scale *= size;
#endif
        } else {
#ifdef PROJECTION_GLOBE
            vec4 projected_center = interpolateProjection(center, center_vector, ele);
            angle_scale *= size * (projected_center.w / paintParams.camera_to_center_distance);
#else
            vec4 projected_center = MLN_ELEM(drawableVector).matrix * vec4(center, ele, 1.0);
#endif
            corner_position += scaled_extrude * size * (projected_center.w / paintParams.camera_to_center_distance);
        }
#ifdef PROJECTION_GLOBE
        vec3 corner_vector = globeRotateVector(center_vector, extrude * angle_scale);
        gl_Position = interpolateProjection(corner_position, corner_vector, ele);
#else
        gl_Position = MLN_ELEM(drawableVector).matrix * vec4(corner_position, ele, 1.0);
#endif
    } else {
#ifdef PROJECTION_GLOBE
        gl_Position = projectTileWithElevation(center, ele);
        if (gl_Position.z / gl_Position.w > 1.0) {
            gl_Position.xy = vec2(10000.0);
        }
#else
        gl_Position = MLN_ELEM(drawableVector).matrix * vec4(center, ele, 1.0);
#endif
        float factor = props.scale_with_map != 0 ? paintParams.camera_to_center_distance : gl_Position.w;
        gl_Position.xy += scaled_extrude * size * factor;
    }

    v_local = extrude * size;
}
";

const NGON_GLSL_FRAGMENT: &str = r"
const highp float NGON_PI = 3.141592653589793;

highp float ngon_corners(highp float corners) {
    return clamp(floor(corners + 0.5), 3.0, 360.0);
}

MLN_LOC(0) in highp vec2 v_local;
#if !defined(HAS_UNIFORM_u_radius)
MLN_LOC(1) in highp float v_radius;
#endif
#if !defined(HAS_UNIFORM_u_corners)
MLN_LOC(2) in highp float v_corners;
#endif
#if !defined(HAS_UNIFORM_u_rotate)
MLN_LOC(3) in highp float v_rotate;
#endif
#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(4) in highp vec4 v_color;
#endif
#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(5) in highp float v_blur;
#endif
#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(6) in highp float v_opacity;
#endif
#if !defined(HAS_UNIFORM_u_stroke_width)
MLN_LOC(7) in highp float v_stroke_width;
#endif
#if !defined(HAS_UNIFORM_u_stroke_color)
MLN_LOC(8) in highp vec4 v_stroke_color;
#endif
#if !defined(HAS_UNIFORM_u_stroke_opacity)
MLN_LOC(9) in highp float v_stroke_opacity;
#endif
#ifdef TERRAIN
MLN_LOC(10) in highp float v_visibility;
#endif

void main() {
#if defined(HAS_UNIFORM_u_radius)
    highp float radius = props.radius;
#else
    highp float radius = v_radius;
#endif
#if defined(HAS_UNIFORM_u_corners)
    highp float corners = props.corners;
#else
    highp float corners = v_corners;
#endif
#if defined(HAS_UNIFORM_u_rotate)
    highp float rotate = props.rotate;
#else
    highp float rotate = v_rotate;
#endif
#if defined(HAS_UNIFORM_u_color)
    highp vec4 color = props.color;
#else
    highp vec4 color = v_color;
#endif
#if defined(HAS_UNIFORM_u_blur)
    highp float blur = props.blur;
#else
    highp float blur = v_blur;
#endif
#if defined(HAS_UNIFORM_u_opacity)
    highp float opacity = props.opacity;
#else
    highp float opacity = v_opacity;
#endif
#if defined(HAS_UNIFORM_u_stroke_width)
    highp float stroke_width = props.stroke_width;
#else
    highp float stroke_width = v_stroke_width;
#endif
#if defined(HAS_UNIFORM_u_stroke_color)
    highp vec4 stroke_color = props.stroke_color;
#else
    highp vec4 stroke_color = v_stroke_color;
#endif
#if defined(HAS_UNIFORM_u_stroke_opacity)
    highp float stroke_opacity = props.stroke_opacity;
#else
    highp float stroke_opacity = v_stroke_opacity;
#endif

    highp float sector = 2.0 * NGON_PI / ngon_corners(corners);

    highp float angle = (dot(v_local, v_local) > 0.0 ? atan(v_local.x, -v_local.y) : 0.0) - rotate * NGON_PI / 180.0;
    highp float normal = (floor(angle / sector) + 0.5) * sector;
    highp float along = length(v_local) * cos(angle - normal);

    highp float stroke = max(stroke_width, 0.0);
    highp float fill_edge = max(radius, 0.0) * cos(sector * 0.5);
    highp float outer_edge = fill_edge + stroke;
    highp float fade = max(blur * outer_edge, fwidth(along));
    highp float coverage = 1.0 - smoothstep(-fade, 0.0, along - outer_edge);
    highp float stroke_t = stroke < 0.01 ? 0.0 : smoothstep(-fade, 0.0, along - fill_edge);

    fragColor = coverage * mix(color * opacity, stroke_color * stroke_opacity, stroke_t);
#ifdef TERRAIN
    fragColor *= v_visibility;
#endif
}
";
