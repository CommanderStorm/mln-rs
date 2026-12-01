// A tile's draw, with the quads of the tile's mask, is built again when the
// tile's mask or its DEM's border changes. The tile's value keeps the texture
// of its DEM, which the tile's next value takes while the DEM and its border
// are the same. The elevation stops texture is made anew when the ramp
// changes, since its size changes with the ramp.

use std::rc::Rc;
use std::sync::Arc;

use mln_engine::draw::projection::{TileTransform, tile_projection};
use mln_engine::draw::{
    Draw, DrawRange, Draws, IndexBuffer, Mesh, MeshDesc, Resources, Texture, Textures, Uniforms, VertexBinding,
    VertexBuffer,
};
use mln_engine::layer::{
    DemContents, EvaluateCx, Evaluation, FrameTile, ImageId, Layer, LayerValues, OnTerrain, PrepareCx,
    RasterLayoutVertex, TileCx, TileData,
};
use mln_engine::source::DemTiles;
use mln_engine::tile::dem::DemUnpack;
use mln_gfx::gpu::TextureFormat;
use mln_gfx::projection_variant::ProjectionVariant;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{TextureFilterType, TextureWrapType};
use mln_gfx::{ColorMode, CullFaceMode, DrawMode};
use mln_style::StyleValue as _;
use mln_style::bitmap::PremultipliedImage;
use mln_style::color::Color;
use mln_style::expression::{
    Dependency, EvaluationContext, GlobalStateMap, from_expression_value, global_state_refs_intersect,
};
use mln_style::layers::ColorRelief;
use mln_style::property::color_ramp::ColorRampPropertyValue;
use mln_style::size::Size;
use mln_style::types::ResamplingType;

use crate::layers::color_relief::programs;
use crate::layers::color_relief::ubo::{ColorReliefDrawableUBO, ColorReliefEvaluatedPropsUBO, ColorReliefTilePropsUBO};
use crate::layers::quads::{
    GlobeTileMeshCache, MaskQuads, QUAD_RANGE, StoredQuads, quad_triangle_indices, raster_vertices,
};

/// The slots of the programs' textures that the draws bind.
const COLOR_STOPS_SLOT: usize = programs::COLOR_RELIEF.texture_slot("color_stops");
const ELEVATION_STOPS_SLOT: usize = programs::COLOR_RELIEF.texture_slot("elevation_stops");
const IMAGE_SLOT: usize = programs::COLOR_RELIEF.texture_slot("image");

/// What the layer keeps of a tile: the mesh that colors its DEM, with the
/// DEM's properties it was built with and the DEM's texture.
pub(crate) struct ReliefTile {
    mesh: Mesh,
    tile_props: ColorReliefTilePropsUBO,
    dem: DemTexture,
}

/// The texture of a DEM's current, possibly backfilled, image, with the id
/// of the tile's contents and the generation of the DEM's border it was
/// made at.
struct DemTexture {
    id: ImageId,
    generation: u64,
    texture: Texture,
}

pub(crate) struct RenderColorReliefLayer {
    // Color ramp data
    color_ramp_size: u32,
    color_ramp_changed: bool,
    /// The global-state snapshot used to generate the cached color ramp and
    /// detect when it needs to be rebuilt.
    color_ramp_global_state: Option<Arc<GlobalStateMap>>,

    /// Elevation values for each stop (RGBA floats, elevation in R).
    elevation_stops_data: Vec<f32>,
    /// RGB colors for each stop
    color_stops: PremultipliedImage,

    // GPU textures
    elevation_stops_texture: Option<Texture>,
    color_stops_texture: Option<Texture>,

    static_data_shared_vertices: Option<VertexBuffer>,
    /// The triangles of the static data's quad.
    static_data_indices: Option<IndexBuffer>,
    globe_meshes: GlobeTileMeshCache<RasterLayoutVertex>,
}

impl RenderColorReliefLayer {
    /// Makes the ramps of the layer's `values`.
    fn update_color_ramp(&mut self, values: &LayerValues<ColorRelief>) {
        // Get the color property value, using default if undefined
        let mut color_value = values.unevaluated.color_relief_color.value().clone();
        if color_value.is_undefined() {
            color_value = ColorRampPropertyValue::default();
            if color_value.is_undefined() {
                // If even the default is undefined, we can't proceed
                return;
            }
        }

        let mut elevation_stops_vector: Vec<f32> = Vec::new();
        let mut color_stops_vector: Vec<Color> = Vec::new();

        let Some(expr) = color_value.expression() else {
            return;
        };

        if let Some(interpolate) = expr.as_interpolate() {
            let stop_count = interpolate.stop_count();

            elevation_stops_vector.reserve(stop_count);
            color_stops_vector.reserve(stop_count);

            // Extract elevation values from stops
            interpolate.each_stop(|elevation, _output_expr| {
                elevation_stops_vector.push(elevation as f32);
            });

            // Evaluate expression at each elevation to get colors
            for &elevation in &elevation_stops_vector {
                // Create evaluation context with elevation as color ramp
                // parameter
                let context = EvaluationContext::with_color_ramp(None, None, Some(f64::from(elevation)))
                    .with_global_state(self.color_ramp_global_state.as_deref());

                // Default to transparent black
                let color = match expr.evaluate(&context) {
                    Ok(result) => from_expression_value::<Color>(&result).unwrap_or(Color::new(0.0, 0.0, 0.0, 0.0)),
                    Err(_) => Color::new(0.0, 0.0, 0.0, 0.0),
                };

                color_stops_vector.push(color);
            }
        } else {
            // Fallback: Sample the color ramp uniformly
            const NUM_SAMPLES: u32 = 256;
            const MIN_ELEVATION: f32 = -500.0;
            const MAX_ELEVATION: f32 = 9000.0;

            elevation_stops_vector.reserve(NUM_SAMPLES as usize);
            color_stops_vector.reserve(NUM_SAMPLES as usize);

            for i in 0..NUM_SAMPLES {
                let t = i as f32 / (NUM_SAMPLES - 1) as f32;
                let elevation = MIN_ELEVATION + t * (MAX_ELEVATION - MIN_ELEVATION);
                elevation_stops_vector.push(elevation);

                let color = color_value.evaluate_ramp(f64::from(elevation), self.color_ramp_global_state.as_deref());
                color_stops_vector.push(color);
            }
        }

        let ramp_size = elevation_stops_vector.len() as u32;
        if ramp_size == 0 {
            return;
        }

        // The ramps at their new size, as RGBA floats and colors, keeping
        // what fits of the last.
        self.elevation_stops_data.resize(ramp_size as usize * 4, 0.0);
        let mut color_stops = PremultipliedImage::new(Size::new(ramp_size, 1));
        let keep = color_stops.data.len().min(self.color_stops.data.len());
        color_stops.data[..keep].copy_from_slice(&self.color_stops.data[..keep]);
        self.color_ramp_size = ramp_size;

        for i in 0..ramp_size as usize {
            // Store elevation in the R channel of an RGBA float vector
            self.elevation_stops_data[i * 4] = elevation_stops_vector[i]; // R = elevation
            self.elevation_stops_data[i * 4 + 1] = 0.0; // G = unused
            self.elevation_stops_data[i * 4 + 2] = 0.0; // B = unused
            self.elevation_stops_data[i * 4 + 3] = 1.0; // A = unused

            // Store colors without premultiplication for proper
            // interpolation
            let color = color_stops_vector[i];
            color_stops.data[i * 4] = (color.r * 255.0) as u8;
            color_stops.data[i * 4 + 1] = (color.g * 255.0) as u8;
            color_stops.data[i * 4 + 2] = (color.b * 255.0) as u8;
            color_stops.data[i * 4 + 3] = (color.a * 255.0) as u8;
        }
        self.color_stops = color_stops;

        self.color_ramp_changed = true;
    }

    /// Makes the ramps' textures again if the ramps changed since.
    fn update_ramp_textures(&mut self, res: &mut Resources<'_>) {
        if !self.color_ramp_changed {
            return;
        }
        // RGBA32F rather than R32F, which llvmpipe can't sample.
        let nearest = SamplerState {
            filter: TextureFilterType::Nearest,
            wrap_u: TextureWrapType::Clamp,
            wrap_v: TextureWrapType::Clamp,
            ..Default::default()
        };
        let elevation_stops = res.texture(TextureFormat::Rgba32Float, nearest);
        let data = bytemuck::cast_slice(self.elevation_stops_data.as_slice());
        if let Err(error) = res.write_texture(&elevation_stops, data, mln_gfx::Size::new(self.color_ramp_size, 1)) {
            res.fail(format!("Uploading the elevation stops failed: {error}"));
        }
        self.elevation_stops_texture = Some(elevation_stops);

        let linear = SamplerState {
            filter: TextureFilterType::Linear,
            wrap_u: TextureWrapType::Clamp,
            wrap_v: TextureWrapType::Clamp,
            ..Default::default()
        };
        let color_stops = Rc::new(self.color_stops.clone());
        match &self.color_stops_texture {
            Some(texture) => {
                res.set_image(texture, color_stops);
                res.set_sampler(texture, linear);
            }
            None => self.color_stops_texture = Some(res.image_texture(color_stops, linear)),
        }

        self.color_ramp_changed = false;
    }
}

/// The texture of `dem`'s image: `previous`, if that was made of the same
/// DEM at its border's generation, or a new one.
fn dem_texture(previous: Option<DemTexture>, res: &mut Resources<'_>, dem: &DemContents) -> DemTexture {
    let (id, generation) = (dem.id(), dem.generation());
    match previous {
        Some(previous) if previous.id == id && previous.generation == generation => previous,
        _ => {
            let texture = res.image_texture(Rc::new(dem.dem().image().clone()), SamplerState::default());
            DemTexture { id, generation, texture }
        }
    }
}

impl Layer for RenderColorReliefLayer {
    type Style = ColorRelief;
    type Input = DemTiles;
    type Tile = ReliefTile;
    const TERRAIN: OnTerrain = OnTerrain::Drapes;

    fn new(values: &LayerValues<ColorRelief>) -> Self {
        // Initialize color ramp data with RGBA format (4 floats per stop)
        let color_ramp_size = 256;
        let mut layer = RenderColorReliefLayer {
            color_ramp_size,
            color_ramp_changed: true,
            color_ramp_global_state: None,
            elevation_stops_data: vec![0.0; color_ramp_size as usize * 4],
            color_stops: PremultipliedImage::new(Size::new(color_ramp_size, 1)),
            elevation_stops_texture: None,
            color_stops_texture: None,
            static_data_shared_vertices: None,
            static_data_indices: None,
            globe_meshes: GlobeTileMeshCache::new(),
        };

        // Initialize with default color ramp immediately to avoid
        // uninitialized state
        layer.update_color_ramp(values);
        layer
    }

    fn evaluate(&mut self, cx: EvaluateCx<'_, Self>) -> Evaluation {
        let parameters = cx.parameters;
        // Build the ramp here rather than in transition(), which has no global
        // state. A new or changed layer always needs one; otherwise only a
        // change to a state key that the ramp reads does.
        let global_state_differs = match (&self.color_ramp_global_state, &parameters.global_state) {
            (None, None) => false,
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            _ => true,
        };
        let ramp_value = cx.values.unevaluated.color_relief_color.value();
        let ramp_affected = parameters.layer_changed
            || (global_state_differs
                && ramp_value.dependencies().intersects(Dependency::GLOBAL_STATE)
                && global_state_refs_intersect(
                    ramp_value.global_state_refs(),
                    parameters.changed_global_state_keys.as_deref(),
                ));
        self.color_ramp_global_state = parameters.global_state.clone();
        if ramp_affected {
            self.update_color_ramp(cx.values);
        }
        let evaluated = &*cx.evaluated;
        if *evaluated.paint.color_relief_opacity.uniform() > 0.0 {
            Evaluation { drapes_by_zoom: false, ..Evaluation::TRANSLUCENT }
        } else {
            Evaluation::NONE
        }
    }

    /// The draw that colors a tile's DEM with the ramps, with the DEM's
    /// texture of the tile's previous value where that is of the same DEM;
    /// none for a tile without a DEM to draw, or before the ramps have
    /// textures.
    fn tile(
        &mut self,
        cx: &mut TileCx<'_, '_, Self>,
        tile: FrameTile<'_, RenderColorReliefLayer>,
        dem: TileData<'_, RenderColorReliefLayer>,
        previous: Option<ReliefTile>,
    ) -> Option<ReliefTile> {
        if !dem.has_data() {
            return None;
        }
        let res = &mut cx.res;
        self.update_ramp_textures(res);
        let RenderColorReliefLayer {
            color_ramp_size,
            elevation_stops_texture,
            color_stops_texture,
            static_data_shared_vertices,
            static_data_indices,
            globe_meshes,
            ..
        } = self;

        let color_relief_shader =
            res.shader_key(&programs::COLOR_RELIEF, Uniforms::default(), cx.base.projection_variant);
        let static_data_shared_vertices =
            &*static_data_shared_vertices.get_or_insert_with(|| res.vertices(&raster_vertices()));
        let static_data_indices = &*static_data_indices.get_or_insert_with(|| res.indexes(&quad_triangle_indices()));
        let (Some(elevation_stops_texture), Some(color_stops_texture)) =
            (elevation_stops_texture.as_ref(), color_stops_texture.as_ref())
        else {
            return None;
        };

        let tile_id = tile.draw_id();
        let masking = &dem.masking;
        let dem_data = dem.dem();
        let unpack = DemUnpack::of(dem_data.encoding);
        let tile_props = ColorReliefTilePropsUBO {
            unpack: unpack.weights_and_base(),
            // Use stride (dim + 2) for dimension, as the texture includes a
            // 1-pixel border
            dimension: [dem_data.stride as f32, dem_data.stride as f32],
            color_ramp_size: *color_ramp_size as i32,
            unpack_scale: unpack.scale,
        };
        let dem_texture = dem_texture(previous.map(|previous| previous.dem), res, dem);

        // The tile's geometry: the globe's mesh of its mask, the mask's
        // quads, the whole tile's quad, or nothing for a tile that better
        // tiles cover.
        let (vertices, vertex_count, indices, ranges): (VertexBuffer, usize, IndexBuffer, Vec<DrawRange>) =
            if cx.base.projection_variant == ProjectionVariant::Globe {
                let globe_mesh = globe_meshes.get(res, &tile_id.canonical, masking.mask(), RasterLayoutVertex::new);
                (
                    globe_mesh.vertices.clone(),
                    globe_mesh.vertices.count(),
                    globe_mesh.indexes.clone(),
                    globe_mesh.ranges.clone(),
                )
            } else {
                let static_quad =
                    |ranges| (static_data_shared_vertices.clone(), 4, static_data_indices.clone(), ranges);
                match StoredQuads::of_mask(res, masking.mask()) {
                    MaskQuads::Quads(quads) => {
                        (quads.vertices.clone(), quads.vertices.count(), quads.indexes.clone(), quads.ranges)
                    }
                    MaskQuads::Whole => static_quad(vec![QUAD_RANGE]),
                    MaskQuads::Nothing => static_quad(Vec::new()),
                }
            };
        let mut draw_textures = Textures::default();
        draw_textures[IMAGE_SLOT] = Some(dem_texture.texture.clone());
        draw_textures[ELEVATION_STOPS_SLOT] = Some(elevation_stops_texture.clone());
        draw_textures[COLOR_STOPS_SLOT] = Some(color_stops_texture.clone());
        let mesh = res.mesh(MeshDesc {
            shader: color_relief_shader,
            color_mode: ColorMode::alpha_blended(),
            cull_face_mode: CullFaceMode::disabled(),
            mode: DrawMode::Triangles(),
            vertices: vec![VertexBinding::of::<RasterLayoutVertex>(&vertices)],
            vertex_count: if ranges.is_empty() { 0 } else { vertex_count },
            instances: None,
            indexes: indices,
            ranges,
            textures: draw_textures,
        });
        Some(ReliefTile { mesh, tile_props, dem: dem_texture })
    }

    /// Pushes the frame's draws of the layer, one of each of its tiles.
    fn prepare(
        &mut self,
        cx: &mut PrepareCx<'_, '_, Self>,
        render_tiles: &[FrameTile<'_, RenderColorReliefLayer>],
        out: &mut Draws,
    ) {
        if cx.base.projection_variant == ProjectionVariant::Mercator {
            self.globe_meshes.clear();
        }
        self.update_ramp_textures(&mut cx.res);
        let RenderColorReliefLayer { elevation_stops_texture, color_stops_texture, .. } = self;

        // Skip rendering if color ramp textures aren't ready
        let (Some(elevation_stops_texture), Some(color_stops_texture)) =
            (elevation_stops_texture.as_ref(), color_stops_texture.as_ref())
        else {
            return;
        };

        let dem_sampler = SamplerState {
            filter: match *cx.values.evaluated.paint.resampling.uniform() {
                ResamplingType::Linear => TextureFilterType::Linear,
                ResamplingType::Nearest => TextureFilterType::Nearest,
            },
            wrap_u: TextureWrapType::Clamp,
            wrap_v: TextureWrapType::Clamp,
            ..Default::default()
        };

        for tile in render_tiles {
            let tile_id = tile.draw_id();
            if !tile.data().is_some_and(DemContents::has_data) {
                cx.tiles.drop_value(&tile.id());
                continue;
            }
            let Some(cached) = cx.tiles.get_mut(&tile.id()) else {
                continue;
            };
            let res = &mut cx.res;
            let dem_texture = &cached.dem.texture;
            res.set_sampler(dem_texture, dem_sampler);
            // The ramps' textures change with the ramps.
            let textures = [
                (IMAGE_SLOT, dem_texture),
                (ELEVATION_STOPS_SLOT, elevation_stops_texture),
                (COLOR_STOPS_SLOT, color_stops_texture),
            ];
            for (slot, texture) in textures {
                cached.mesh.set_texture(res, slot, Some(texture));
            }
            let projection = tile_projection(&tile_id.to_unwrapped(), cx.frame, TileTransform::NONE);
            let drawable = ColorReliefDrawableUBO { matrix: projection.fallback_matrix.as_mat4().to_cols_array() };
            let draw = Draw { order: cached.mesh.seq(), ..Draw::DEFAULT };
            let projection = projection.ubo();
            out.main().push_at(&cached.mesh, tile_id, &projection, draw, (drawable, cached.tile_props));
        }

        let opacity = *cx.values.evaluated.paint.color_relief_opacity.uniform();
        let props = ColorReliefEvaluatedPropsUBO { opacity, pad_eval0: 0.0, pad_eval1: 0.0, pad_eval2: 0.0 };
        out.main().block(&props);
    }
}
