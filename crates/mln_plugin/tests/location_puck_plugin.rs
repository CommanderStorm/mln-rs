//! End-to-end validation of `org.maplibre.location-puck` built purely on the C
//! Plugin ABI (`mln_plugin`):
//! - Runs `crates/mln_location_puck/render-tests/manifest.json` with
//!   `tile_worker_codec = 0` and `tile_worker_codec = 2`.
//! - Runs rendered-feature query tests (filter, spatial `within`, layer order
//!   with tile features) driven 100% through `libmaplibre_native_c`'s C API.

mod common;

use core::mem::offset_of;
use std::path::Path;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use mln_plugin::{
    Alignment, AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind, Color,
    ColorMode, CullFaceMode, DrawMode, DrawOptions, DrawRange, Draws, EvaluateCx, EvaluatedLayer, Evaluation,
    FrameQueryCx, GlslEsSource, GlslSource, LatLng, LayerDesc, LayerInput, LayerInstance, LayerPlugin, Mesh, MeshDesc,
    MslSource, PrepareCx, Program, ProgramDesc, ProjectionMode, ProjectionVariant, PropertyDefault, PropertyDesc,
    RegistryBuilder, RenderPasses, Result, ScreenPoint, ShaderStages, TerrainMode, TextureDesc, TextureRead, TileId,
    TileOrder, TileTransform, Variants, Vec2, VertexAttribute, VertexBinding, View, WgslSource,
};

// ---------------------------------------------------------------------------
// Paint property slots
// ---------------------------------------------------------------------------

const SLOT_POSITION: u32 = 0;
const SLOT_BEARING: u32 = 1;
const SLOT_BEARING_VISIBLE: u32 = 2;
const SLOT_BEARING_RADIUS: u32 = 3;
const SLOT_BEARING_ARROW_COLOR: u32 = 4;
const SLOT_BEARING_ACCURACY: u32 = 5;
const SLOT_BEARING_ACCURACY_RADIUS: u32 = 6;
const SLOT_BEARING_ACCURACY_COLOR: u32 = 7;
const SLOT_ACCURACY_RADIUS: u32 = 8;
const SLOT_ACCURACY_COLOR: u32 = 9;
const SLOT_ACCURACY_BORDER_WIDTH: u32 = 10;
const SLOT_ACCURACY_BORDER_COLOR: u32 = 11;
const SLOT_RADIUS: u32 = 12;
const SLOT_COLOR: u32 = 13;
const SLOT_BORDER_WIDTH: u32 = 14;
const SLOT_BORDER_COLOR: u32 = 15;
const SLOT_SHADOW_RADIUS: u32 = 16;
const SLOT_SHADOW_COLOR: u32 = 17;
const SLOT_PERSPECTIVE_COMPENSATION: u32 = 18;
const SLOT_TILT_DISPLACEMENT: u32 = 19;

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

const EXTENT: f64 = 8192.0;
const TILE_SIZE: f64 = 512.0;

// ---------------------------------------------------------------------------
// Shader block & program
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct PartDraw {
    style: [f32; 4],
    fill: [f32; 4],
    border: [f32; 4],
    ground: [f32; 4],
    center: [f32; 2],
    axis_x: [f32; 2],
    axis_y: [f32; 2],
    pad1: f32,
    pad2: f32,
}

fn build_puck_program() -> Result<Program> {
    let members = [
        BlockMember::new("style", BlockMemberType::Vec4, offset_of!(PartDraw, style) as u32),
        BlockMember::new("fill", BlockMemberType::Vec4, offset_of!(PartDraw, fill) as u32),
        BlockMember::new("border", BlockMemberType::Vec4, offset_of!(PartDraw, border) as u32),
        BlockMember::new("ground", BlockMemberType::Vec4, offset_of!(PartDraw, ground) as u32),
        BlockMember::new("center", BlockMemberType::Vec2, offset_of!(PartDraw, center) as u32),
        BlockMember::new("axis_x", BlockMemberType::Vec2, offset_of!(PartDraw, axis_x) as u32),
        BlockMember::new("axis_y", BlockMemberType::Vec2, offset_of!(PartDraw, axis_y) as u32),
        BlockMember::new("pad1", BlockMemberType::Float, offset_of!(PartDraw, pad1) as u32),
        BlockMember::new("pad2", BlockMemberType::Float, offset_of!(PartDraw, pad2) as u32),
    ];
    let buffers = [BufferDesc {
        name: "drawableVector",
        kind: BufferKind::Storage,
        slot: 0,
        stages: ShaderStages::Vertex,
        variants: Variants::All,
        block: Some(BlockDesc { name: "PartDraw", byte_size: size_of::<PartDraw>() as u32, members: &members }),
        storage_stride: size_of::<PartDraw>() as u32,
    }];
    let attributes = [AttributeDesc::new("pos", AttributeFormat::Short2)];
    let textures = [
        TextureDesc::UNUSED,
        TextureDesc {
            name: "ground_depth",
            read: TextureRead::Texels,
            stages: ShaderStages::Vertex,
            variants: Variants::Standing,
        },
    ];
    let wgsl_vert = format!("{}{PUCK_WGSL_VERTEX}", common::GROUND_VISIBILITY_WGSL);
    let msl_src = format!("{}{PUCK_MSL_SOURCE}", common::GROUND_VISIBILITY_MSL);
    let glsl_vert = format!("{}{PUCK_GLSL_VERTEX}", common::GROUND_VISIBILITY_GLSL);
    let highp_samplers = ["ground_depth"];

    Program::create(&ProgramDesc {
        name: "LocationPuckShader",
        buffers: &buffers,
        paint_params: Some(ShaderStages::Vertex),
        projection: ProjectionMode::PerDraw,
        attributes: &attributes,
        instance_attributes: &[],
        textures: &textures,
        properties: &[],
        wgsl: Some(WgslSource { vertex: &wgsl_vert, fragment: PUCK_WGSL_FRAGMENT, prelude: PUCK_WGSL_PRELUDE }),
        msl: Some(MslSource {
            vertex_main_function: "vertexMain",
            fragment_main_function: "fragmentMain",
            source: &msl_src,
            fast_math: true,
        }),
        glsl: Some(GlslSource { vertex: &glsl_vert, fragment: PUCK_GLSL_FRAGMENT }),
        glsl_es: Some(GlslEsSource {
            vertex: &glsl_vert,
            fragment: PUCK_GLSL_FRAGMENT,
            member_precisions: &[],
            attribute_precisions: &[],
            highp_samplers: &highp_samplers,
        }),
    })
}

// ---------------------------------------------------------------------------
// Anchors & parts math
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Anchor {
    tile: TileId,
    point: [f64; 2],
    height: f64,
    pixels_to_tile_units: f64,
    tile_units_per_meter: f64,
    distance: f64,
}

fn anchors(view: View<'_>, at: LatLng, height: impl Fn(TileId, [f64; 2]) -> f64) -> Vec<Anchor> {
    let info = view.info();
    let zoom = u32::from(info.integer_zoom);
    let tiles = f64::from(1u32 << zoom);
    let pixels_to_tile_units = EXTENT / (TILE_SIZE * 2f64.powf(info.zoom - f64::from(zoom)));

    let mut copies: Vec<(i32, (f64, f64))> = Vec::new();
    if info.is_globe {
        if let Ok(near) = view.lat_lng_near_center(at)
            && let Ok((wx, wy)) = view.world_from_lat_lng(near)
        {
            copies.push((wx.floor() as i32, (wx - wx.floor(), wy)));
        }
    } else if info.world_wraps {
        if let Ok(p) = view.world_from_lat_lng(at.wrapped())
            && let Ok(wraps) = view.world_copies()
            && let (Some(&first), Some(&last)) = (wraps.iter().min(), wraps.iter().max())
        {
            copies.extend((i32::from(first) - 1..=i32::from(last) + 1).map(|wrap| (wrap, p)));
        }
    } else if let Ok((wx, wy)) = view.world_from_lat_lng(at)
        && wx.is_finite()
        && wy.is_finite()
    {
        copies.push((0, (wx, wy)));
    }

    let tile_units_per_meter = tiles * EXTENT / view.ground_meters_per_world_unit_at(at);
    let last = tiles as u32 - 1;
    copies
        .into_iter()
        .filter_map(|(wrap, (px, py))| {
            let (x, y) = (px * tiles, py * tiles);
            let cx = (x as u32).min(last);
            let cy = (y.max(0.0) as u32).min(last);
            let tile = TileId::unwrapped(wrap, zoom, cx, cy);
            let point = [(x - f64::from(cx)) * EXTENT, (y - f64::from(cy)) * EXTENT];
            let h = height(tile, point);
            let drawn = view.project_tile_point(tile, point[0], point[1], h).ok()?;
            let distance = drawn.signed_distance_from_camera;
            (distance > 0.0 && !drawn.occluded).then(|| Anchor {
                tile,
                point,
                height: h,
                pixels_to_tile_units: pixels_to_tile_units * view.map_aligned_scale_at(tile, point[0], point[1]),
                tile_units_per_meter,
                distance,
            })
        })
        .collect()
}

fn to_screen(view: View<'_>, tile: TileId, point: [f64; 2], height: f64) -> Option<ScreenPoint> {
    let at = view.project_tile_point(tile, point[0], point[1], height).ok()?;
    if at.occluded || at.signed_distance_from_camera <= 0.0 {
        return None;
    }
    let info = view.info();
    Some(ScreenPoint {
        x: (at.clip_x + 1.0) * f64::from(info.width) * 0.5,
        y: (1.0 - at.clip_y) * f64::from(info.height) * 0.5,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Disc = 0,
    Sector = 1,
    Shadow = 2,
    Arrow = 3,
}

#[derive(Clone, Copy)]
enum Place {
    Ground,
    Lifted,
    Dropped,
}

#[derive(Clone, Copy)]
enum Radius {
    Pixels(f32),
    Meters(f32),
}

#[derive(Clone, Copy)]
enum Border {
    Pixels(f32),
    Share(f32),
}

impl Border {
    fn is_positive(self) -> bool {
        match self {
            Self::Pixels(w) | Self::Share(w) => w > 0.0,
        }
    }
}

#[derive(Clone, Copy)]
struct Part {
    shape: Shape,
    place: Place,
    radius: Radius,
    turns: bool,
    border_width: Border,
    half_width: f32,
    fill: Color,
    border: Color,
    hit: bool,
}

impl Part {
    fn outline(&self) -> Vec<[f64; 2]> {
        if self.shape == Shape::Arrow {
            return vec![[0.0, -1.0], [0.39, -0.28], [-0.39, -0.28]];
        }
        let sides = 24;
        (0..sides)
            .map(|i| {
                let (sin, cos) = (f64::from(i) * std::f64::consts::TAU / f64::from(sides)).sin_cos();
                [cos, sin]
            })
            .collect()
    }
}

fn parts(evaluated: EvaluatedLayer<'_>) -> Vec<Part> {
    let f = |slot| evaluated.paint_f32(slot).unwrap_or(0.0).max(0.0);
    let c = |slot| evaluated.paint_color(slot).unwrap_or(Color::TRANSPARENT);
    let bearing_visible = evaluated.paint_bool(SLOT_BEARING_VISIBLE).unwrap_or(false);

    let make = |shape, place, radius, fill| Part {
        shape,
        place,
        radius,
        turns: true,
        border_width: Border::Pixels(0.0),
        half_width: 0.0,
        fill,
        border: Color::TRANSPARENT,
        hit: false,
    };

    let accuracy = Part {
        turns: false,
        border_width: Border::Pixels(f(SLOT_ACCURACY_BORDER_WIDTH)),
        border: c(SLOT_ACCURACY_BORDER_COLOR),
        ..make(Shape::Disc, Place::Ground, Radius::Meters(f(SLOT_ACCURACY_RADIUS)), c(SLOT_ACCURACY_COLOR))
    };
    let half_width = evaluated.paint_f32(SLOT_BEARING_ACCURACY).unwrap_or(0.0).clamp(0.0, 180.0).to_radians();
    let sector = Part {
        half_width,
        ..make(
            Shape::Sector,
            Place::Ground,
            Radius::Pixels(if half_width > 0.0 { f(SLOT_BEARING_ACCURACY_RADIUS) } else { 0.0 }),
            c(SLOT_BEARING_ACCURACY_COLOR),
        )
    };
    let shadow = make(Shape::Shadow, Place::Dropped, Radius::Pixels(f(SLOT_SHADOW_RADIUS)), c(SLOT_SHADOW_COLOR));
    let arrow = Part {
        hit: true,
        ..make(Shape::Arrow, Place::Lifted, Radius::Pixels(f(SLOT_BEARING_RADIUS)), c(SLOT_BEARING_ARROW_COLOR))
    };
    let (radius, border) = (f(SLOT_RADIUS), f(SLOT_BORDER_WIDTH));
    let outer = if radius > 0.0 { radius + border } else { 0.0 };
    let puck = Part {
        border_width: Border::Share(if outer > 0.0 { border / outer } else { 0.0 }),
        border: c(SLOT_BORDER_COLOR),
        hit: true,
        ..make(Shape::Disc, Place::Lifted, Radius::Pixels(outer), c(SLOT_COLOR))
    };

    let heading = [sector, arrow].map(|p| bearing_visible.then_some(p));
    [Some(accuracy), heading[0], Some(shadow), heading[1], Some(puck)]
        .into_iter()
        .flatten()
        .filter(|p| p.fill.a > 0.0 || (p.border.a > 0.0 && p.border_width.is_positive()))
        .filter(|p| match p.radius {
            Radius::Pixels(r) | Radius::Meters(r) => r > 0.0,
        })
        .collect()
}

struct GroundFrame {
    point: [f64; 2],
    height: f64,
    pixel: f64,
    meter: f64,
    lift: [f64; 2],
    heading: (f64, f64),
}

impl GroundFrame {
    fn new(evaluated: EvaluatedLayer<'_>, view: View<'_>, anchor: &Anchor) -> Self {
        let info = view.info();
        let farther = anchor.distance / info.camera_to_center_distance;
        let compensation =
            f64::from(evaluated.paint_f32(SLOT_PERSPECTIVE_COMPENSATION).unwrap_or(0.85).clamp(0.0, 1.0));
        let scale = 1.0 - compensation + farther * compensation;
        let pixel = scale * anchor.pixels_to_tile_units;

        let up = -info.angle_rad;
        let tilt_disp = f64::from(evaluated.paint_f32(SLOT_TILT_DISPLACEMENT).unwrap_or(0.0).max(0.0));
        let lift = info.pitch_rad * tilt_disp * farther * pixel;
        let bearing_deg = f64::from(evaluated.paint_rotation_degrees(SLOT_BEARING).unwrap_or(0.0));
        Self {
            point: anchor.point,
            height: anchor.height,
            pixel,
            meter: anchor.tile_units_per_meter,
            lift: [up.sin() * lift, -up.cos() * lift],
            heading: bearing_deg.to_radians().sin_cos(),
        }
    }

    fn square(&self, part: &Part) -> [[f64; 2]; 3] {
        let [x, y] = self.point;
        let [dx, dy] = self.lift;
        let center = match part.place {
            Place::Ground => [x, y],
            Place::Lifted => [x + dx, y + dy],
            Place::Dropped => [x - dx, y - dy],
        };
        let radius = match part.radius {
            Radius::Pixels(r) => f64::from(r) * self.pixel,
            Radius::Meters(r) => f64::from(r) * self.meter,
        };
        let (sin, cos) = if part.turns { self.heading } else { (0.0, 1.0) };
        [center, [cos * radius, sin * radius], [-sin * radius, cos * radius]]
    }

    fn draw(&self, part: &Part, pixel_ratio: f32) -> PartDraw {
        let [center, axis_x, axis_y] = self.square(part).map(|v| v.map(|c| c as f32));
        let (border_width, share) = match part.border_width {
            Border::Pixels(w) => (w * pixel_ratio, 0.0),
            Border::Share(s) => (s, 1.0),
        };
        let [x, y] = self.point.map(|c| c as f32);
        PartDraw {
            style: [f32::from(part.shape as u8), border_width, part.half_width, share],
            fill: part.fill.to_premultiplied(),
            border: part.border.to_premultiplied(),
            ground: [x, y, self.height as f32, 0.0],
            center,
            axis_x,
            axis_y,
            pad1: 0.0,
            pad2: 0.0,
        }
    }
}

fn visible_outline(ring: &[[f64; 2]], screen: impl Fn([f64; 2]) -> Option<Vec2>) -> Vec<Vec2> {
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

// ---------------------------------------------------------------------------
// LayerPlugin & LayerInstance implementation
// ---------------------------------------------------------------------------

struct LocationPuckPlugin {
    program: Arc<Program>,
    ground_depth_slot: u32,
}

impl LocationPuckPlugin {
    fn new() -> Result<Self> {
        let program = Arc::new(build_puck_program()?);
        let ground_depth_slot = program.texture_slot("ground_depth")?;
        Ok(Self { program, ground_depth_slot })
    }
}

struct LocationPuckInstance {
    program: Arc<Program>,
    ground_depth_slot: u32,
    quad: Option<(ProjectionVariant, Mesh)>,
}

impl LocationPuckInstance {
    fn make_quad(&self, res: &mut mln_plugin::Resources<'_>, variant: ProjectionVariant) -> Result<Mesh> {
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
            indexes: Some(&indexes),
            ranges: &[DrawRange::indexes(6)],
            textures: &[],
        })
    }
}

impl LayerPlugin for LocationPuckPlugin {
    type Instance = LocationPuckInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: "org.maplibre.location-puck",
            input: LayerInput::Frame,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::StandsHidingBehindGround,
            is_volume: false,
            properties: PUCK_PROPERTIES,
        }
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        Ok(LocationPuckInstance {
            program: Arc::clone(&self.program),
            ground_depth_slot: self.ground_depth_slot,
            quad: None,
        })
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
            let at = GroundFrame::new(evaluated, view, &anchor);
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
        let geometry: Vec<Vec2> = cx.geometry().iter().map(|p| Vec2::new(p.x as f32, p.y as f32)).collect();
        let has_ground = cx.has_ground();
        let height = |tile: TileId, [x, y]: [f64; 2]| {
            if has_ground { f64::from(cx.ground_height(tile, x as f32, y as f32)) } else { 0.0 }
        };
        let part_list = parts(evaluated);
        let hit = anchors(view, position, height).iter().any(|anchor| {
            let ground = GroundFrame::new(evaluated, view, anchor);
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
                    Some(Vec2::new(s.x as f32, s.y as f32))
                };
                common::polygons_intersect(&geometry, &visible_outline(&outline, screen))
            });
            meets && shows()
        });
        if hit {
            let _ = cx.push_point_feature(position);
        }
    }
}

// ---------------------------------------------------------------------------
// Render-test suite validation (codec = 0 and codec = 2)
// ---------------------------------------------------------------------------

fn build_puck_registry() -> mln_plugin::Registry {
    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder.register_layer(LocationPuckPlugin::new().expect("puck program")).expect("register location-puck plugin");
    builder.build().expect("build registry")
}

fn run_puck_render_suite(tile_worker_codec: usize) {
    let registry = build_puck_registry();
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("resolve registry handle");
    let engine_registry = extracted.registry();

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").to_owned());
    let manifest = Path::new(&manifest_dir).join("../mln_location_puck/render-tests/manifest.json");
    let output = tempfile::tempdir().expect("tempdir");
    let mut arguments = render_test::Arguments::new(manifest, output.path().to_path_buf());
    arguments.tile_worker_codec = tile_worker_codec;
    let summary =
        render_test::run(&arguments, Some(render_test::map::factory(engine_registry))).expect("render-test run");
    assert!(
        summary.passed(),
        "C-ABI location-puck render tests failed (tile_worker_codec={tile_worker_codec}): {:?}",
        summary.statistics
    );
    assert!(!summary.results.is_empty(), "expected location-puck render tests to run");
}

#[test]
fn location_puck_render_tests_via_c_plugin_abi() {
    for tile_worker_codec in [0, 2] {
        run_puck_render_suite(tile_worker_codec);
    }
}

// ---------------------------------------------------------------------------
// Query validation driven 100% through libmaplibre_native_c's C API
// ---------------------------------------------------------------------------

const SIDE: u32 = 256;
const PUCK_LAYER: &str = r#"{"id": "puck", "type": "org.maplibre.location-puck", "paint": {"puck-position": [-1, 0]}}"#;
const CIRCLE_LAYER: &str = r#"{"id": "circle", "type": "circle", "source": "point", "paint": {"circle-radius": 20}}"#;

fn render_c_map(layers: &[&str]) -> (mln_plugin::Registry, common::CMapHost) {
    let registry = build_puck_registry();
    let host = common::CMapHost::new(&registry, SIDE, SIDE);
    let style = format!(
        r#"{{"version": 8, "zoom": 3, "layers": [{}], "sources": {{
            "point": {{"type": "geojson", "data": {{"type": "Point", "coordinates": [-1, 0]}}}}
        }}}}"#,
        layers.join(", ")
    );
    host.set_style_json(&style);
    host.render_still();
    (registry, host)
}

fn query_layers_at_puck(host: &common::CMapHost, filter: &str) -> Vec<String> {
    let x = f64::from(SIDE) / 2.0 - 4096.0 / 360.0;
    let y = f64::from(SIDE) / 2.0;
    host.query_point(x, y, Some(filter)).into_iter().map(|f| f.layer_id).collect()
}

#[test]
fn location_puck_query_respects_filter_via_c_api() {
    let (_reg, host) = render_c_map(&[PUCK_LAYER]);
    assert_eq!(query_layers_at_puck(&host, "true"), ["puck"]);
    assert_eq!(query_layers_at_puck(&host, "false"), Vec::<String>::new());
}

#[test]
fn location_puck_query_respects_within_polygon_via_c_api() {
    let (_reg, host) = render_c_map(&[PUCK_LAYER]);
    let within = |west: f64, east: f64| {
        let ring = format!("[[{west},-1],[{east},-1],[{east},1],[{west},1],[{west},-1]]");
        format!(r#"["within", {{"type": "Polygon", "coordinates": [{ring}]}}]"#)
    };
    assert_eq!(query_layers_at_puck(&host, &within(-1.5, -0.5)), ["puck"]);
    assert_eq!(query_layers_at_puck(&host, &within(0.5, 1.5)), Vec::<String>::new());
}

#[test]
fn location_puck_query_orders_with_tile_features_via_c_api() {
    let (_reg, host) = render_c_map(&[CIRCLE_LAYER, PUCK_LAYER]);
    assert_eq!(query_layers_at_puck(&host, "true"), ["puck", "circle"]);
    let (_reg, host) = render_c_map(&[PUCK_LAYER, CIRCLE_LAYER]);
    assert_eq!(query_layers_at_puck(&host, "true"), ["circle", "puck"]);
}

// ---------------------------------------------------------------------------
// Shader sources (WGSL, MSL, GLSL / GLSL ES)
// ---------------------------------------------------------------------------

const PUCK_WGSL_PRELUDE: &str = r"
const PUCK_MARGIN: f32 = 1.15;
";

const PUCK_WGSL_VERTEX: &str = r"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) point: vec2<f32>,
    @location(1) @interpolate(flat) style: vec4<f32>,
    @location(2) @interpolate(flat) fill: vec4<f32>,
    @location(3) @interpolate(flat) border: vec4<f32>,
#ifdef TERRAIN
    @location(4) @interpolate(flat) visibility: f32,
#endif
};

@vertex
fn main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let drawable = drawableVector[globalIndex.value];
    let projection = projectionVector[globalIndex.value];

    let point = vec2<f32>(f32(in.pos.x), f32(in.pos.y)) * PUCK_MARGIN;
    let ground = drawable.center + drawable.axis_x * point.x + drawable.axis_y * point.y;
#ifdef TERRAIN
    let height = drawable.ground.z;
    let view_height = paintParams.world_size.y / paintParams.pixel_ratio;
    out.visibility = ground_visibility(projectTileWithElevation(drawable.ground.xy, height, projection), view_height);
#else
    let height = 0.0;
#endif
    out.position = projectTileWithElevation(ground, height, projection);
    out.point = point;
    out.style = drawable.style;
    out.fill = drawable.fill;
    out.border = drawable.border;
    return out;
}
";

const PUCK_WGSL_FRAGMENT: &str = r"
struct FragmentInput {
    @location(0) point: vec2<f32>,
    @location(1) @interpolate(flat) style: vec4<f32>,
    @location(2) @interpolate(flat) fill: vec4<f32>,
    @location(3) @interpolate(flat) border: vec4<f32>,
#ifdef TERRAIN
    @location(4) @interpolate(flat) visibility: f32,
#endif
};

fn puck_shape(in: FragmentInput) -> vec4<f32> {
    let p = in.point;
    let shape = i32(in.style.x + 0.5);
    let radius = length(p);

    let a = vec2<f32>(0.0, -1.0);
    let b = vec2<f32>(0.39, -0.28);
    let d = vec2<f32>(-0.39, -0.28);
    let e0 = b - a;
    let e1 = d - b;
    let e2 = a - d;
    let v0 = p - a;
    let v1 = p - b;
    let v2 = p - d;
    let q0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
    let q1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
    let q2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
    let s = sign(e0.x * e2.y - e0.y * e2.x);
    let q = min(min(vec2<f32>(dot(q0, q0), s * (v0.x * e0.y - v0.y * e0.x)),
                    vec2<f32>(dot(q1, q1), s * (v1.x * e1.y - v1.y * e1.x))),
                    vec2<f32>(dot(q2, q2), s * (v2.x * e2.y - v2.y * e2.x)));
    let arrow = -sqrt(q.x) * sign(q.y);

    let distance = select(radius - 1.0, arrow, shape == 3);
    let pixel = max(length(vec2<f32>(dpdx(distance), dpdy(distance))), 0.000001);
    let pixels = distance / pixel;
    let angle = atan2(abs(p.x), -p.y);
    let angle_pixel = max(length(vec2<f32>(dpdx(angle), dpdy(angle))), 0.000001);
    let inside = 1.0 - smoothstep(-0.5, 0.5, pixels);

    if (shape == 0) {
        let width = select(in.style.y, in.style.y / pixel, in.style.w > 0.0);
        let ring = select(0.0, smoothstep(-width - 0.5, -width + 0.5, pixels), width > 0.0);
        return mix(in.fill, in.border, ring) * inside;
    }
    var coverage = 1.0;
    if (shape == 1) {
        let half_width = in.style.z;
        if (half_width < 3.1415926) {
            coverage = 1.0 - smoothstep(half_width - angle_pixel, half_width + angle_pixel, angle);
        }
        coverage *= 1.0 - smoothstep(0.0, 1.0, radius);
    } else if (shape == 2) {
        coverage = exp(-3.0 * radius * radius) * (1.0 - smoothstep(0.7, 1.0, radius));
    }
    return in.fill * coverage * inside;
}

@fragment
fn main(in: FragmentInput) -> @location(0) vec4<f32> {
#ifdef TERRAIN
    return puck_shape(in) * in.visibility;
#else
    return puck_shape(in);
#endif
}
";

const PUCK_MSL_SOURCE: &str = r"
constant float PUCK_MARGIN = 1.15;

struct FragmentStage {
    float4 position [[position, invariant]];
    float2 point;
    float4 style [[flat]];
    float4 fill [[flat]];
    float4 border [[flat]];
#if defined(TERRAIN)
    float visibility [[flat]];
#endif
};

FragmentStage vertex vertexMain(thread const VertexStage vertx [[stage_in]] MLN_VERTEX_BINDINGS) {
    device const PartDraw& drawable = drawableVector[uboIndex];
    device const ProjectionUBO& projection = projectionVector[uboIndex];

    const float2 point = float2(vertx.pos) * PUCK_MARGIN;
    const float2 ground = drawable.center + drawable.axis_x * point.x + drawable.axis_y * point.y;
#if defined(TERRAIN)
    const float height = drawable.ground.z;
    const float view_height = paintParams.world_size.y / paintParams.pixel_ratio;
    const float visibility = ground_visibility(projectTileWithElevation(drawable.ground.xy, height, projection), view_height, ground_depth);
#else
    const float height = 0.0;
#endif
    return {
        .position = projectTileWithElevation(ground, height, projection),
        .point = point,
        .style = drawable.style,
        .fill = drawable.fill,
        .border = drawable.border,
#if defined(TERRAIN)
        .visibility = visibility,
#endif
    };
}

float4 puck_shape(FragmentStage in) {
    const float2 p = in.point;
    const int shape = int(in.style.x + 0.5);
    const float radius = length(p);

    const float2 a = float2(0.0, -1.0);
    const float2 b = float2(0.39, -0.28);
    const float2 d = float2(-0.39, -0.28);
    const float2 e0 = b - a;
    const float2 e1 = d - b;
    const float2 e2 = a - d;
    const float2 v0 = p - a;
    const float2 v1 = p - b;
    const float2 v2 = p - d;
    const float2 q0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
    const float2 q1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
    const float2 q2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
    const float s = sign(e0.x * e2.y - e0.y * e2.x);
    const float2 q = min(min(float2(dot(q0, q0), s * (v0.x * e0.y - v0.y * e0.x)),
                             float2(dot(q1, q1), s * (v1.x * e1.y - v1.y * e1.x))),
                             float2(dot(q2, q2), s * (v2.x * e2.y - v2.y * e2.x)));
    const float arrow = -sqrt(q.x) * sign(q.y);

    const float distance = shape == 3 ? arrow : radius - 1.0;
    const float pixel = max(length(float2(dfdx(distance), dfdy(distance))), 0.000001);
    const float pixels = distance / pixel;
    const float angle = atan2(abs(p.x), -p.y);
    const float angle_pixel = max(length(float2(dfdx(angle), dfdy(angle))), 0.000001);
    const float inside = 1.0 - smoothstep(-0.5, 0.5, pixels);

    if (shape == 0) {
        const float width = in.style.w > 0.0 ? in.style.y / pixel : in.style.y;
        const float ring = width > 0.0 ? smoothstep(-width - 0.5, -width + 0.5, pixels) : 0.0;
        return mix(in.fill, in.border, ring) * inside;
    }
    float coverage = 1.0;
    if (shape == 1) {
        const float half_width = in.style.z;
        if (half_width < 3.1415926) {
            coverage = 1.0 - smoothstep(half_width - angle_pixel, half_width + angle_pixel, angle);
        }
        coverage *= 1.0 - smoothstep(0.0, 1.0, radius);
    } else if (shape == 2) {
        coverage = exp(-3.0 * radius * radius) * (1.0 - smoothstep(0.7, 1.0, radius));
    }
    return in.fill * coverage * inside;
}

half4 fragment fragmentMain(FragmentStage in [[stage_in]] MLN_FRAGMENT_BINDINGS) {
    float4 color_out = puck_shape(in);
#if defined(TERRAIN)
    color_out *= in.visibility;
#endif
    return half4(color_out);
}
";

const PUCK_GLSL_VERTEX: &str = r"
const highp float PUCK_MARGIN = 1.15;

MLN_LOC(0) out highp vec2 v_point;
MLN_LOC(1) flat out highp vec4 v_style;
MLN_LOC(2) flat out highp vec4 v_fill;
MLN_LOC(3) flat out highp vec4 v_border;
#ifdef TERRAIN
MLN_LOC(4) flat out highp float v_visibility;
#endif

void main() {
    highp vec2 point = vec2(a_pos) * PUCK_MARGIN;
    highp vec2 ground = MLN_ELEM(drawableVector).center + MLN_ELEM(drawableVector).axis_x * point.x + MLN_ELEM(drawableVector).axis_y * point.y;
#ifdef TERRAIN
    highp float height = MLN_ELEM(drawableVector).ground.z;
    highp float view_height = paintParams.world_size.y / paintParams.pixel_ratio;
    v_visibility = ground_visibility(projectTileWithElevation(MLN_ELEM(drawableVector).ground.xy, height), view_height);
#else
    highp float height = 0.0;
#endif
    gl_Position = projectTileWithElevation(ground, height);
    v_point = point;
    v_style = MLN_ELEM(drawableVector).style;
    v_fill = MLN_ELEM(drawableVector).fill;
    v_border = MLN_ELEM(drawableVector).border;
}
";

const PUCK_GLSL_FRAGMENT: &str = r"
MLN_LOC(0) in highp vec2 v_point;
MLN_LOC(1) flat in highp vec4 v_style;
MLN_LOC(2) flat in highp vec4 v_fill;
MLN_LOC(3) flat in highp vec4 v_border;
#ifdef TERRAIN
MLN_LOC(4) flat in highp float v_visibility;
#endif

highp vec4 puck_shape() {
    highp vec2 p = v_point;
    int shape = int(v_style.x + 0.5);
    highp float radius = length(p);

    highp vec2 a = vec2(0.0, -1.0);
    highp vec2 b = vec2(0.39, -0.28);
    highp vec2 d = vec2(-0.39, -0.28);
    highp vec2 e0 = b - a;
    highp vec2 e1 = d - b;
    highp vec2 e2 = a - d;
    highp vec2 v0 = p - a;
    highp vec2 v1 = p - b;
    highp vec2 v2 = p - d;
    highp vec2 q0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
    highp vec2 q1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
    highp vec2 q2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
    highp float s = sign(e0.x * e2.y - e0.y * e2.x);
    highp vec2 q = min(min(vec2(dot(q0, q0), s * (v0.x * e0.y - v0.y * e0.x)),
                           vec2(dot(q1, q1), s * (v1.x * e1.y - v1.y * e1.x))),
                           vec2(dot(q2, q2), s * (v2.x * e2.y - v2.y * e2.x)));
    highp float arrow = -sqrt(q.x) * sign(q.y);

    highp float distance = shape == 3 ? arrow : radius - 1.0;
    highp float pixel = max(length(vec2(dFdx(distance), dFdy(distance))), 0.000001);
    highp float pixels = distance / pixel;
    highp float angle = atan(abs(p.x), -p.y);
    highp float angle_pixel = max(length(vec2(dFdx(angle), dFdy(angle))), 0.000001);
    highp float inside = 1.0 - smoothstep(-0.5, 0.5, pixels);

    if (shape == 0) {
        highp float width = v_style.w > 0.0 ? v_style.y / pixel : v_style.y;
        highp float ring = width > 0.0 ? smoothstep(-width - 0.5, -width + 0.5, pixels) : 0.0;
        return mix(v_fill, v_border, ring) * inside;
    }
    highp float coverage = 1.0;
    if (shape == 1) {
        highp float half_width = v_style.z;
        if (half_width < 3.1415926) {
            coverage = 1.0 - smoothstep(half_width - angle_pixel, half_width + angle_pixel, angle);
        }
        coverage *= 1.0 - smoothstep(0.0, 1.0, radius);
    } else if (shape == 2) {
        coverage = exp(-3.0 * radius * radius) * (1.0 - smoothstep(0.7, 1.0, radius));
    }
    return v_fill * coverage * inside;
}

void main() {
    fragColor = puck_shape();
#ifdef TERRAIN
    fragColor *= v_visibility;
#endif
}
";
