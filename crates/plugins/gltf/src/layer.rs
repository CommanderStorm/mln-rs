//! The `org.maplibre.gltf` layer plugin implementation.

use core::f64::consts::TAU;
use core::mem::offset_of;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use glam::{DVec3, Mat3, Vec2 as GlamVec2, Vec3};
use mln_plugin::{
    AttributeFormat, Color, ColorMode, Composite, CullFaceMode, CullFaceSide, CullFaceWinding, DepthMode, DrawMode,
    DrawOptions, DrawRange, Draws, Error, EvaluateCx, EvaluatedLayer, Evaluation, FeatureType, GroundHeights, Hit,
    HitCx, Host, ImageAlpha, IndexBuffer, LayerBlend, LayerDesc, LayerInput, LayerInstance, LayerPlugin, LightAnchor,
    LightInfo, LoadedResource, MapMode, Mesh, MeshDesc, PointI16, PrepareCx, Program, ProjectionVariant,
    PropertyDefault, PropertyDesc, RenderPasses, ResourceBuilder, ResourceDecodeCx, ResourceId, ResourceUse, Resources,
    Result, SamplerState, TILE_EXTENT, TerrainMode, Texture, TextureFormat, Tile, TileBuildCx, TileCx, TileGeometry,
    TileGeometryBuilder, TileOrder, TileTransform, VertexAttribute, VertexBinding, VertexBuffer, ViewInfo,
    WeakResource,
};

use crate::glb;
use crate::program::{GltfDrawableUbo, GltfPropsUbo, create_program};
use crate::wire::{
    ALPHA_MODE_BLEND, BUFFER_INDICES, BUFFER_PRIMITIVES, BUFFER_VERTICES, DecodedPrimitive, ModelVertex, ResourceGroup,
    decode_indices, decode_primitives, decode_tile_metadata, encode_tile_metadata,
};

/// The style layer type name for [`GltfPlugin`].
pub const LAYER_TYPE: &str = "org.maplibre.gltf";

/// WGS84 equatorial radius in meters (matches Web Mercator tile scale).
const EARTH_RADIUS_M: f64 = 6_378_137.0;

/// Depth offset for the translucent depth pre-pass fallback (`16` steps of a
/// 24-bit depth buffer, matching `fill-extrusion`).
const DEPTH_PASS_SETBACK: f32 = 1.0 / (1u32 << 20) as f32;

const LAYOUT_MODEL_URL: u32 = 0;

const SLOT_HEADING: u32 = 0;
const SLOT_PITCH: u32 = 1;
const SLOT_ROLL: u32 = 2;
const SLOT_SCALE: u32 = 3;
const SLOT_SCALE_MODE: u32 = 4;
const SLOT_ALTITUDE: u32 = 5;
const SLOT_COLOR: u32 = 6;
const SLOT_OPACITY: u32 = 7;
const SLOT_OCCLUSION: u32 = 8;

const SCALE_MODES: &[&str] = &["meters", "viewport"];

const GLTF_PROPERTIES: &[PropertyDesc<'static>] = &[
    PropertyDesc::resource("model-url", "", ResourceUse::DRAW),
    PropertyDesc::paint_data_driven("model-heading", "heading", PropertyDefault::RotationDegrees(0.0)),
    PropertyDesc::paint_data_driven("model-pitch", "pitch", PropertyDefault::Float(0.0)),
    PropertyDesc::paint_data_driven("model-roll", "roll", PropertyDefault::Float(0.0)),
    PropertyDesc::paint_data_driven("model-scale", "scale", PropertyDefault::Float(1.0)),
    PropertyDesc::paint("model-scale-mode", PropertyDefault::Enum { variants: SCALE_MODES, default_index: 0 }),
    PropertyDesc::paint_data_driven("model-altitude", "altitude", PropertyDefault::Float(0.0)),
    PropertyDesc::paint_data_driven("model-color", "color", PropertyDefault::Color(Color::WHITE)),
    PropertyDesc::paint("model-opacity", PropertyDefault::Float(1.0)),
    PropertyDesc::paint("model-occlusion", PropertyDefault::Bool(true)),
];

/// Layer plugin for `org.maplibre.gltf`.
///
/// Register it on an in-process registry with
/// `RegistryBuilder::add_layer_plugin(GltfPlugin::new())` or over the C Plugin
/// ABI with `mln_plugin_c::RegistryBuilder::register_layer(GltfPlugin::new())`.
#[derive(Debug, Default)]
pub struct GltfPlugin {
    program: Option<Program>,
    base_color_slot: u32,
}

impl GltfPlugin {
    /// Creates an uninitialized `org.maplibre.gltf` plugin ready to register.
    #[must_use]
    pub const fn new() -> Self {
        Self { program: None, base_color_slot: 0 }
    }
}

/// Render-mode key capturing state baked into each tile [`Mesh`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderMode {
    occlusion: bool,
    use_composite: bool,
    use_depth_prepass: bool,
}

impl RenderMode {
    fn of(evaluated: EvaluatedLayer<'_>, composites_with_frame_depth: bool) -> Self {
        let opacity = evaluated.paint_f32(SLOT_OPACITY).unwrap_or(1.0).clamp(0.0, 1.0);
        let occlusion = evaluated.paint_bool(SLOT_OCCLUSION).unwrap_or(true);
        let translucent = opacity < 1.0;
        let use_composite = occlusion && translucent && composites_with_frame_depth;
        let use_depth_prepass = occlusion && translucent && !use_composite;
        Self { occlusion, use_composite, use_depth_prepass }
    }
}

/// Uploaded GPU buffers and textures shared by every tile and feature
/// referencing a loaded `.glb` [`ResourceId`].
struct CachedModel {
    weak: WeakResource,
    vertices: VertexBuffer,
    vertex_count: usize,
    indices: IndexBuffer,
    textures: Vec<Option<Texture>>,
    primitives: Vec<DecodedPrimitive>,
}

/// One instanced draw (and optional depth pre-pass draw) for a primitive of a
/// model placed in a tile.
struct TileDraw {
    mesh: Mesh,
    ground_heights: GroundHeights,
    depth_mesh: Option<Mesh>,
    depth_ground_heights: Option<GroundHeights>,
    primitive: DecodedPrimitive,
}

/// Per-layer render-thread instance for [`GltfPlugin`].
pub struct GltfInstance {
    program: Program,
    base_color_slot: u32,
    white_texture: Option<Texture>,
    model_cache: BTreeMap<ResourceId, CachedModel>,
}

/// Per-tile GPU resources for [`GltfInstance`].
pub struct GltfTileResources {
    variant: ProjectionVariant,
    render_mode: RenderMode,
    groups: Vec<ResourceGroup>,
    anchors: Vec<PointI16>,
    draws: Vec<TileDraw>,
}

impl GltfInstance {
    fn ensure_white_texture(&mut self, res: &mut Resources<'_>) -> Result<Texture> {
        if let Some(ref tex) = self.white_texture {
            return Ok(tex.clone());
        }
        let tex = res.create_texture(TextureFormat::Rgba8Unorm, SamplerState::default())?;
        res.write_texture(&tex, &[255, 255, 255, 255], 1, 1)?;
        self.white_texture = Some(tex.clone());
        Ok(tex)
    }

    fn get_or_upload_model(&mut self, res: &mut Resources<'_>, loaded: &LoadedResource) -> Result<&CachedModel> {
        let id = loaded.id();
        match self.model_cache.entry(id) {
            Entry::Occupied(e) => Ok(e.into_mut()),
            Entry::Vacant(e) => {
                let prim_bytes = loaded
                    .buffer(BUFFER_PRIMITIVES)
                    .ok_or_else(|| Error::invalid_state("decoded glTF missing primitive metadata buffer"))?;
                let vert_bytes = loaded
                    .buffer(BUFFER_VERTICES)
                    .ok_or_else(|| Error::invalid_state("decoded glTF missing vertex buffer"))?;
                let idx_bytes = loaded
                    .buffer(BUFFER_INDICES)
                    .ok_or_else(|| Error::invalid_state("decoded glTF missing index buffer"))?;

                let primitives = decode_primitives(prim_bytes);
                let vertex_stride = size_of::<ModelVertex>() as u32;
                let vertex_count = vert_bytes.len() / size_of::<ModelVertex>();
                let indices_vec = decode_indices(idx_bytes);

                if primitives.is_empty() || vertex_count == 0 || indices_vec.is_empty() {
                    return Err(Error::invalid_state("decoded glTF has empty geometry"));
                }

                let vertices = res.create_vertices(vert_bytes, vertex_count, vertex_stride)?;
                let indices = res.create_indexes(&indices_vec)?;

                let mut textures = Vec::with_capacity(loaded.image_count());
                for i in 0..loaded.image_count() {
                    if let Some(img) = loaded.image(i)
                        && img.width > 0
                        && img.height > 0
                    {
                        let tex = res.create_texture(TextureFormat::Rgba8Unorm, SamplerState::default())?;
                        res.write_texture(&tex, img.pixels, img.width, img.height)?;
                        textures.push(Some(tex));
                    } else {
                        textures.push(None);
                    }
                }

                Ok(e.insert(CachedModel {
                    weak: loaded.downgrade(),
                    vertices,
                    vertex_count,
                    indices,
                    textures,
                    primitives,
                }))
            }
        }
    }

    fn build_tile_draws(
        &mut self,
        res: &mut Resources<'_>,
        tile: Tile<'_>,
        evaluated: EvaluatedLayer<'_>,
        variant: ProjectionVariant,
        render_mode: RenderMode,
        groups: &[ResourceGroup],
    ) -> Result<Vec<TileDraw>> {
        let Some(tile_anchors) = tile.geometry_vertices(0) else {
            return Ok(Vec::new());
        };
        let paint = tile.paint_attributes(res, evaluated);
        let white = self.ensure_white_texture(res)?;

        let vertex_attrs = [
            VertexAttribute::new("pos", AttributeFormat::Float3, offset_of!(ModelVertex, pos) as u32),
            VertexAttribute::new("normal", AttributeFormat::Float3, offset_of!(ModelVertex, normal) as u32),
            VertexAttribute::new("texcoord", AttributeFormat::Float2, offset_of!(ModelVertex, texcoord) as u32),
            VertexAttribute::new(
                "vertex_color",
                AttributeFormat::UByte4Normalized,
                offset_of!(ModelVertex, color) as u32,
            ),
        ];
        let instance_attrs = [VertexAttribute::new("anchor", AttributeFormat::Short2, 0)];
        let instance_bindings = [VertexBinding {
            buffer: &tile_anchors,
            stride: size_of::<PointI16>() as u32,
            first_vertex: 0,
            attributes: &instance_attrs,
        }];

        let mut draws = Vec::new();
        for group in groups {
            if group.instance_count == 0 {
                continue;
            }
            let Some(loaded) = tile.resource(group.resource_idx) else {
                continue;
            };
            let Ok(_) = self.get_or_upload_model(res, &loaded) else {
                continue;
            };
            let Some(model) = self.model_cache.get(&loaded.id()) else {
                continue;
            };

            let vertex_bindings = [VertexBinding {
                buffer: &model.vertices,
                stride: size_of::<ModelVertex>() as u32,
                first_vertex: 0,
                attributes: &vertex_attrs,
            }];

            for &prim in &model.primitives {
                if prim.index_count == 0 {
                    continue;
                }
                let cull_face_mode = if prim.double_sided != 0 {
                    CullFaceMode::DISABLED
                } else {
                    CullFaceMode { enabled: true, side: CullFaceSide::Back, winding: CullFaceWinding::Ccw }
                };
                let tex = if prim.has_texture() {
                    model.textures.get(prim.image_index as usize).and_then(Option::as_ref).unwrap_or(&white)
                } else {
                    &white
                };
                let textures = [Some(tex)];
                let range = [DrawRange {
                    first_index: prim.first_index,
                    index_count: prim.index_count,
                    base_vertex: prim.first_vertex as i32,
                    first_instance: group.first_instance,
                    instance_count: group.instance_count,
                }];

                let is_blend = prim.alpha_mode == ALPHA_MODE_BLEND;
                let color_mode = if is_blend || !render_mode.occlusion || render_mode.use_depth_prepass {
                    ColorMode::AlphaBlended
                } else {
                    ColorMode::Unblended
                };

                let mesh = res.create_mesh(&MeshDesc {
                    program: &self.program,
                    projection_variant: variant,
                    extra_defines: &[],
                    paint_attributes: paint.as_ref(),
                    color_mode,
                    cull_face_mode,
                    draw_mode: DrawMode::Triangles,
                    vertex_bindings: &vertex_bindings,
                    vertex_count: model.vertex_count,
                    instance_bindings: &instance_bindings,
                    indexes: &model.indices,
                    ranges: &range,
                    textures: &textures,
                })?;
                if prim.has_texture() {
                    let _ = mesh.set_sampler(res, self.base_color_slot, prim.sampler_state());
                }
                let ground_heights = res.create_ground_heights()?;

                let (depth_mesh, depth_ground_heights) = if render_mode.use_depth_prepass && !is_blend {
                    let dm = res.create_mesh(&MeshDesc {
                        program: &self.program,
                        projection_variant: variant,
                        extra_defines: &[],
                        paint_attributes: paint.as_ref(),
                        color_mode: ColorMode::Disabled,
                        cull_face_mode,
                        draw_mode: DrawMode::Triangles,
                        vertex_bindings: &vertex_bindings,
                        vertex_count: model.vertex_count,
                        instance_bindings: &instance_bindings,
                        indexes: &model.indices,
                        ranges: &range,
                        textures: &textures,
                    })?;
                    if prim.has_texture() {
                        let _ = dm.set_sampler(res, self.base_color_slot, prim.sampler_state());
                    }
                    (Some(dm), Some(res.create_ground_heights()?))
                } else {
                    (None, None)
                };

                draws.push(TileDraw { mesh, ground_heights, depth_mesh, depth_ground_heights, primitive: prim });
            }
        }
        Ok(draws)
    }
}

impl LayerPlugin for GltfPlugin {
    type Instance = GltfInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: LAYER_TYPE,
            input: LayerInput::GeometryTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Stands,
            is_volume: true,
            properties: GLTF_PROPERTIES,
            reports_content_elevation: true,
            reads_style_images: false,
            participates_in_placement: false,
        }
    }

    fn init(&mut self, host: &Host<'_>) -> Result<()> {
        let program = create_program(host)?;
        self.base_color_slot = program.texture_slot("base_color")?;
        self.program = Some(program);
        Ok(())
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        let program = self
            .program
            .clone()
            .ok_or_else(|| Error::invalid_state("GltfPlugin::init must run before create_instance"))?;
        Ok(GltfInstance {
            program,
            base_color_slot: self.base_color_slot,
            white_texture: None,
            model_cache: BTreeMap::new(),
        })
    }

    fn decode_resource(&self, cx: &ResourceDecodeCx<'_>, out: &mut ResourceBuilder<'_>) -> Result<()> {
        let model = glb::parse_glb(cx.bytes())?;
        for img_bytes in &model.images {
            out.add_encoded_image(img_bytes, ImageAlpha::Premultiplied)?;
        }
        out.add_buffer(bytemuck::cast_slice(&model.primitives))?;
        out.add_buffer(bytemuck::cast_slice(&model.vertices))?;
        out.add_buffer(bytemuck::cast_slice(&model.indices))?;
        Ok(())
    }

    fn build_tile_geometry(&self, cx: &mut TileBuildCx<'_>, out: &mut TileGeometryBuilder<'_>) -> Result<()> {
        let all = cx.mode() == MapMode::Tile;
        let in_tile =
            |p: PointI16| (0..TILE_EXTENT).contains(&i32::from(p.x)) && (0..TILE_EXTENT).contains(&i32::from(p.y));

        // Pass 1: collect (resource_idx, feature_idx, points) so features
        // sharing a `.glb` URL can be grouped contiguously for GPU instancing.
        let mut entries: Vec<(u32, usize, Vec<PointI16>)> = Vec::new();
        for feature_idx in 0..cx.feature_count() {
            let info = cx.load_feature(feature_idx)?;
            if info.feature_type != FeatureType::Point {
                continue;
            }
            let Some(resource_idx) = cx.eval_draw_resource(0, LAYOUT_MODEL_URL, true)? else {
                continue;
            };
            let mut points = Vec::new();
            for ring_idx in 0..info.ring_count {
                let Some(ring) = cx.feature_ring(ring_idx) else {
                    continue;
                };
                for &p in ring.as_ref() {
                    if all || in_tile(p) {
                        points.push(p);
                    }
                }
            }
            if !points.is_empty() {
                entries.push((resource_idx, feature_idx, points));
            }
        }

        if entries.is_empty() {
            return Ok(());
        }

        entries.sort_by_key(|&(res_idx, feat_idx, _)| (res_idx, feat_idx));

        // Pass 2: emit contiguous instance anchors and populate paint binders
        // in the exact same order so each resource group draws in one instanced range.
        let mut anchors: Vec<PointI16> = Vec::new();
        let mut groups: Vec<ResourceGroup> = Vec::new();
        for (resource_idx, feature_idx, points) in entries {
            cx.load_feature(feature_idx)?;
            let first_instance = anchors.len() as u32;
            let count = points.len() as u32;
            anchors.extend(points);
            cx.populate_binders(anchors.len())?;
            cx.index_current_feature()?;
            if let Some(last) = groups.last_mut()
                && last.resource_idx == resource_idx
            {
                last.instance_count += count;
            } else {
                groups.push(ResourceGroup { resource_idx, first_instance, instance_count: count });
            }
        }

        if anchors.is_empty() {
            return Ok(());
        }

        let anchor_verts: Vec<[i16; 2]> = anchors.iter().map(|p| [p.x, p.y]).collect();
        out.add_vertices(bytemuck::cast_slice(&anchor_verts), anchor_verts.len(), size_of::<[i16; 2]>() as u32)?;
        out.set_metadata(&encode_tile_metadata(&groups, &anchors))?;

        // Conservative upper bound on content elevation for high-pitch tile cover.
        let mut max_elev = 0.0f32;
        for layer_idx in 0..cx.layer_count() {
            if let Some(layer) = cx.layer(layer_idx) {
                let alt = layer.paint_f32_constant_or(SLOT_ALTITUDE, 0.0).unwrap_or(0.0).max(0.0);
                let meters_mode = layer.paint_enum(SLOT_SCALE_MODE).unwrap_or(0) == 0;
                let scale = if meters_mode {
                    layer.paint_f32_constant_or(SLOT_SCALE, 1.0).unwrap_or(1.0).max(0.0)
                } else {
                    0.0
                };
                max_elev = max_elev.max(alt + scale * 10.0);
            }
        }
        if max_elev > 0.0 {
            out.set_max_elevation(max_elev)?;
        }

        Ok(())
    }

    fn query_radius(&self, geometry: TileGeometry<'_>, evaluated: EvaluatedLayer<'_>) -> f32 {
        let layer_id = evaluated.id();
        let scale = geometry
            .binder_statistics_max_f32(layer_id, SLOT_SCALE)
            .or_else(|| evaluated.paint_is_constant(SLOT_SCALE).then(|| evaluated.paint_f32(SLOT_SCALE).ok()).flatten())
            .unwrap_or(1.0);
        if evaluated.paint_enum(SLOT_SCALE_MODE).unwrap_or(0) == 1 { scale.clamp(4.0, 256.0) } else { 16.0 }
    }
}

impl LayerInstance for GltfInstance {
    type TileResources = GltfTileResources;

    fn evaluate(&mut self, cx: EvaluateCx<'_>) -> Evaluation {
        let evaluated = cx.evaluated();
        let opacity = evaluated.paint_f32(SLOT_OPACITY).unwrap_or(1.0);
        let scale = evaluated.paint_f32_constant_or(SLOT_SCALE, 1.0).unwrap_or(1.0);
        if opacity > 0.0 && scale > 0.0 {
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
        let (groups, anchors) = decode_tile_metadata(geometry.metadata());
        if groups.is_empty() || anchors.is_empty() {
            return Ok(None);
        }
        let evaluated = cx.evaluated();
        let variant = cx.projection_variant();
        let render_mode = RenderMode::of(evaluated, cx.frame().info().composites_with_frame_depth);
        let mut res = cx.resources();
        let draws = self.build_tile_draws(&mut res, tile, evaluated, variant, render_mode, &groups)?;
        Ok(Some(GltfTileResources { variant, render_mode, groups, anchors, draws }))
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, draws: &mut Draws<'_>) {
        // Evict GPU buffers and textures whose `.glb` resource is no longer held by any tile.
        self.model_cache.retain(|_, entry| entry.weak.is_alive());

        let evaluated = cx.evaluated();
        let frame = cx.frame();
        let frame_info = frame.info();
        let view = frame.view();
        let view_info = view.info();
        let zoom = view_info.zoom as f32;
        let variant = cx.projection_variant();
        let render_mode = RenderMode::of(evaluated, frame_info.composites_with_frame_depth);
        let opacity = evaluated.paint_f32(SLOT_OPACITY).unwrap_or(1.0).clamp(0.0, 1.0);
        let layer_id = evaluated.id();
        let tile_count = cx.tile_count();

        let mut main = draws.main();
        if render_mode.use_composite {
            let _ = main.set_composite(Composite { opacity, blend: LayerBlend::Normal, frame_depth: true });
        }

        let effective_opacity = if render_mode.use_composite { 1.0 } else { opacity };
        if let Ok(props_ubo) = build_props_ubo(evaluated, frame.light(), view_info, effective_opacity) {
            let _ = main.set_block(&self.program, "props", bytemuck::bytes_of(&props_ubo));
        }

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

            if tile_res.variant != variant || tile_res.render_mode != render_mode {
                if let Ok(rebuilt) =
                    self.build_tile_draws(&mut res, tile, evaluated, variant, render_mode, &tile_res.groups)
                {
                    tile_res.draws = rebuilt;
                    tile_res.variant = variant;
                    tile_res.render_mode = render_mode;
                }
            } else if changes.any_paint()
                && let Some(paint) = tile.paint_attributes(&mut res, evaluated)
            {
                for d in &tile_res.draws {
                    let _ = d.mesh.set_paint(&mut res, &paint);
                    if let Some(ref dm) = d.depth_mesh {
                        let _ = dm.set_paint(&mut res, &paint);
                    }
                }
            }

            if tile_res.draws.is_empty() {
                continue;
            }

            if frame_info.has_ground {
                for d in &mut tile_res.draws {
                    let _ =
                        d.ground_heights.apply(&d.mesh, &mut res, frame, draw_id, "ground_height", &tile_res.anchors);
                    if let (Some(dm), Some(gh)) = (&d.depth_mesh, &mut d.depth_ground_heights) {
                        let _ = gh.apply(dm, &mut res, frame, draw_id, "ground_height", &tile_res.anchors);
                    }
                }
            }

            let Ok(color_proj) = frame.tile_projection(
                draw_id,
                TileTransform {
                    near_clipped: !frame_info.terrain,
                    volume_depth: true,
                    depth_setback: 0.0,
                    ..TileTransform::default()
                },
            ) else {
                continue;
            };

            let depth_proj = if render_mode.use_depth_prepass {
                frame
                    .tile_projection(
                        draw_id,
                        TileTransform {
                            near_clipped: !frame_info.terrain,
                            volume_depth: true,
                            depth_setback: DEPTH_PASS_SETBACK,
                            ..TileTransform::default()
                        },
                    )
                    .ok()
            } else {
                None
            };

            let num_tiles = 2.0f64.powi(draw_id.canonical_z as i32);
            let tile_y0 = (f64::from(draw_id.canonical_y) / num_tiles) as f32;
            let inv_world_tile_units = (1.0 / (f64::from(TILE_EXTENT) * num_tiles)) as f32;
            let tile_units_per_equator_meter = (f64::from(TILE_EXTENT) * num_tiles / (TAU * EARTH_RADIUS_M)) as f32;
            let pixels_to_tile_units = draw_id.pixels_to_tile_units(1.0, zoom);
            let globe_extrude_scale = view.globe_extrude_scale(draw_id);

            let interp_a = [
                geometry.binder_interpolation_factor(layer_id, SLOT_HEADING, zoom),
                geometry.binder_interpolation_factor(layer_id, SLOT_PITCH, zoom),
                geometry.binder_interpolation_factor(layer_id, SLOT_ROLL, zoom),
                geometry.binder_interpolation_factor(layer_id, SLOT_SCALE, zoom),
            ];
            let interp_b = [
                geometry.binder_interpolation_factor(layer_id, SLOT_ALTITUDE, zoom),
                geometry.binder_interpolation_factor(layer_id, SLOT_COLOR, zoom),
                globe_extrude_scale,
                0.0,
            ];
            let tile_scale = [tile_y0, inv_world_tile_units, tile_units_per_equator_meter, pixels_to_tile_units];

            for d in &tile_res.draws {
                let p = d.primitive;
                let ubo = GltfDrawableUbo {
                    base_color_factor: p.base_color_factor,
                    emissive_and_cutoff: [
                        p.emissive_factor[0],
                        p.emissive_factor[1],
                        p.emissive_factor[2],
                        p.alpha_cutoff,
                    ],
                    tile_scale,
                    interp_a,
                    interp_b,
                    alpha_mode: i32::from(p.alpha_mode),
                    unlit: i32::from(p.unlit),
                    has_texture: i32::from(p.has_texture()),
                    pad: 0,
                };
                let bytes = bytemuck::bytes_of(&ubo);

                if let (Some(dm), Some(dp)) = (&d.depth_mesh, &depth_proj) {
                    let opts = DrawOptions {
                        order: dm.seq(),
                        opaque: false,
                        depth: DepthMode::Volume { write: true },
                        clip: false,
                    };
                    let _ = main.push_at(dm, tile_id, dp, opts, &[bytes]);
                }

                let is_blend = p.alpha_mode == ALPHA_MODE_BLEND;
                let priority: i64 = if is_blend { 2 } else { 1 };
                let depth = if render_mode.occlusion { DepthMode::Volume { write: !is_blend } } else { DepthMode::Off };
                let opts = DrawOptions {
                    order: (priority << 56) + d.mesh.seq(),
                    opaque: false,
                    depth,
                    clip: render_mode.use_depth_prepass && !is_blend,
                };
                let _ = main.push_at(&d.mesh, tile_id, &color_proj, opts, &[bytes]);
            }
        }
    }

    fn hit(&self, cx: HitCx<'_>) -> Hit {
        let evaluated = cx.evaluated();
        if evaluated.paint_f32(SLOT_OPACITY).unwrap_or(1.0) <= 0.0 {
            return Hit::Miss;
        }
        let scale = cx.eval_paint_f32(SLOT_SCALE).unwrap_or(1.0);
        if scale <= 0.0 {
            return Hit::Miss;
        }
        let altitude = f64::from(cx.eval_paint_f32(SLOT_ALTITUDE).unwrap_or(0.0));
        let scale_mode_viewport = evaluated.paint_enum(SLOT_SCALE_MODE).unwrap_or(0) == 1;
        let info = cx.info();
        let view = cx.view();
        let view_h = f64::from(view.info().height);
        let screen_query: Vec<GlamVec2> =
            info.screen_geometry.iter().map(|p| GlamVec2::new(p.x as f32, (view_h - p.y) as f32)).collect();
        if screen_query.is_empty() {
            return Hit::Miss;
        }

        let radius_px = if scale_mode_viewport { scale.max(4.0) } else { 12.0 };
        for ring_idx in 0..info.feature_ring_count {
            let Some(ring) = cx.feature_ring(ring_idx) else {
                continue;
            };
            for &point in ring.as_ref() {
                let elev = (if info.has_ground { cx.ground_height(point) } else { 0.0 }) + altitude;
                let Some(vp) = cx.viewport_point(f64::from(point.x), f64::from(point.y), elev) else {
                    continue;
                };
                let center = GlamVec2::new(vp.x, vp.y);
                let hit = screen_query.iter().any(|&q| q.distance_squared(center) <= radius_px * radius_px)
                    || point_in_screen_box(&screen_query, center, radius_px);
                if hit && cx.shows(f64::from(point.x), f64::from(point.y), elev) {
                    return Hit::InPlace;
                }
            }
        }
        Hit::Miss
    }
}

fn point_in_screen_box(query: &[GlamVec2], center: GlamVec2, pad: f32) -> bool {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in query {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    center.x >= min_x - pad && center.x <= max_x + pad && center.y >= min_y - pad && center.y <= max_y + pad
}

fn srgb_to_linear_channel(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

fn build_props_ubo(
    evaluated: EvaluatedLayer<'_>,
    light: LightInfo,
    view: ViewInfo,
    opacity: f32,
) -> Result<GltfPropsUbo> {
    let raw_light = Vec3::from_array(light.position);
    let rotated_light = if light.anchor == LightAnchor::Viewport {
        Mat3::from_rotation_z(-(view.angle_rad as f32)) * raw_light
    } else {
        raw_light
    };
    let light_esu = rotated_light.try_normalize().unwrap_or(Vec3::Z);

    let (sin_lng, cos_lng) = view.center.longitude.to_radians().sin_cos();
    let (sin_lat, cos_lat) = view.center.latitude.to_radians().sin_cos();
    let east = DVec3::new(cos_lng, 0.0, -sin_lng);
    let south = DVec3::new(sin_lng * sin_lat, -cos_lat, cos_lng * sin_lat);
    let up = DVec3::new(sin_lng * cos_lat, sin_lat, cos_lng * cos_lat);
    let globe_light = (east * f64::from(light_esu.x) + south * f64::from(light_esu.y) + up * f64::from(light_esu.z))
        .try_normalize()
        .unwrap_or(DVec3::Y)
        .as_vec3();

    let light_lin = [
        srgb_to_linear_channel(light.color.r),
        srgb_to_linear_channel(light.color.g),
        srgb_to_linear_channel(light.color.b),
        0.0,
    ];

    Ok(GltfPropsUbo {
        color: evaluated.paint_color_constant_or(SLOT_COLOR, Color::WHITE)?.to_premultiplied(),
        light_dir: [light_esu.x, light_esu.y, light_esu.z, light.intensity.clamp(0.0, 1.0)],
        globe_light_dir: [globe_light.x, globe_light.y, globe_light.z, opacity],
        light_color: light_lin,
        heading: evaluated.paint_rotation_degrees(SLOT_HEADING).unwrap_or(0.0),
        pitch: evaluated.paint_f32_constant_or(SLOT_PITCH, 0.0)?,
        roll: evaluated.paint_f32_constant_or(SLOT_ROLL, 0.0)?,
        scale: evaluated.paint_f32_constant_or(SLOT_SCALE, 1.0)?,
        altitude: evaluated.paint_f32_constant_or(SLOT_ALTITUDE, 0.0)?,
        scale_mode: evaluated.paint_enum(SLOT_SCALE_MODE)? as i32,
        pad1: 0.0,
        pad2: 0.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_descriptor_matches_3d_model_contracts() {
        let plugin = GltfPlugin::new();
        let desc = plugin.desc();
        assert_eq!(desc.name, LAYER_TYPE);
        assert_eq!(desc.input, LayerInput::GeometryTiles);
        assert_eq!(desc.terrain_mode, TerrainMode::Stands);
        assert!(desc.is_volume);
        assert!(desc.reports_content_elevation);
        assert!(!desc.reads_style_images);
        assert!(!desc.participates_in_placement);
        assert_eq!(desc.properties.len(), 10);
        assert_eq!(desc.properties[0].name, "model-url");
        assert!(matches!(
            desc.properties[0].default,
            PropertyDefault::Resource { default_url: "", usage, kind: 0 } if usage == ResourceUse::DRAW
        ));
    }

    #[test]
    fn registers_on_engine_registry_and_parses_style_properties() {
        let mut builder = mln_engine::RegistryBuilder::new();
        mln_builtins::register_builtins(&mut builder).expect("builtins");
        builder.add_layer_plugin(GltfPlugin::new()).expect("register gltf plugin");
        let registry = builder.build();

        let style_json = r##"{
            "version": 8,
            "sources": {
                "pts": {
                    "type": "geojson",
                    "data": {
                        "type": "Feature",
                        "geometry": { "type": "Point", "coordinates": [0, 0] },
                        "properties": { "url": "https://example.com/a.glb", "hdg": 90 }
                    }
                }
            },
            "layers": [{
                "id": "models",
                "type": "org.maplibre.gltf",
                "source": "pts",
                "layout": { "model-url": ["get", "url"] },
                "paint": {
                    "model-heading": ["get", "hdg"],
                    "model-pitch": 10,
                    "model-roll": -5,
                    "model-scale": 24,
                    "model-scale-mode": "viewport",
                    "model-altitude": 15,
                    "model-color": "#ff8844",
                    "model-opacity": 0.75,
                    "model-occlusion": false
                }
            }]
        }"##;
        mln_style::Style::from_json(registry.style(), style_json).expect("valid org.maplibre.gltf style");
    }
}
