// A tile's draw, with the quads of the tile's mask, stays until the tile's
// mask, or an image source's mesh, changes, and is then built again. The
// tile's value keeps the texture of its image, in the context's store, which
// the tile's next value takes while the image is the same. A raster tile's
// texture has mips whatever the layer's resampling, which only a linear
// sampler reads, so that a change of resampling keeps it. An image source's
// has none: its render tests expect the sharpness of its full-size texels,
// which mips blur. While a tile fades with its parent's image, its value
// also keeps a draw of the same geometry that binds that image as the
// second.

use std::rc::Rc;
use std::time::Duration;

use mln_engine::draw::projection::{TileTransform, tile_projection};
use mln_engine::draw::{
    Composite, Draw, DrawRange, Draws, Group, IndexBuffer, LayerFrame, Mesh, MeshDesc, Resources, Texture, Textures,
    Uniforms, VertexBinding, VertexBuffer,
};
use mln_engine::layer::{
    EvaluateCx, EvaluatedLayer, Evaluation, FrameTile, ImageId, ImageQuad, Layer, LayerValues, OnTerrain, PrepareCx,
    RasterLayoutVertex, RasterTile, TileCx, TileData, TileFade,
};
use mln_engine::source::RasterTiles;
use mln_engine::tile::{OverscaledTileID, UnwrappedTileID};
use mln_gfx::gpu::ShaderKey;
use mln_gfx::projection_variant::ProjectionVariant;
use mln_gfx::shaders::layer_ubo::ProjectionUBO;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{TextureFilterType, TextureWrapType};
use mln_gfx::{ColorMode, CullFaceMode, DrawMode};
use mln_style::hash::HashMap;
use mln_style::layers::Raster;
use mln_style::types::{RasterResamplingType, ResamplingType};

use crate::layers::quads::{
    GlobeTileMeshCache, MaskQuads, QUAD_RANGE, StoredQuads, quad_triangle_indices, raster_vertices,
};
use crate::layers::raster::programs;
use crate::layers::raster::ubo::{RasterDrawableUBO, RasterEvaluatedPropsUBO};

/// The slots of the programs' textures that the draws bind.
const IMAGE0_SLOT: usize = programs::RASTER.texture_slot("image0");
const IMAGE1_SLOT: usize = programs::RASTER.texture_slot("image1");

/// The most samples that the layer's linear sampler takes along a pixel's
/// footprint, as many as most devices allow.
const MAX_ANISOTROPY: u8 = 16;

/// The tile extent's geometry, which a tile draws that its mask keeps
/// whole.
struct StaticGeometry {
    vertices: VertexBuffer,
    indexes: IndexBuffer,
}

impl StaticGeometry {
    /// The tile extent's quad, made through `res`.
    fn new(res: &mut Resources<'_>) -> StaticGeometry {
        StaticGeometry { vertices: res.vertices(&raster_vertices()), indexes: res.indexes(&quad_triangle_indices()) }
    }
}

pub(crate) struct RenderRasterLayer {
    static_geometry: Option<StaticGeometry>,
    globe_meshes: GlobeTileMeshCache<RasterLayoutVertex>,
    /// The textures of the images that the frame's tiles fade with, of
    /// parents that the layer doesn't draw, by image.
    parent_textures: HashMap<ImageId, Texture>,
}

/// What the layer keeps of a tile: the draw of its image, and the image's
/// texture, with the image's id and whether the texture has mips.
pub(crate) struct ImageDraw {
    mesh: Mesh,
    image: ImageId,
    texture: Texture,
    mipmapped: bool,
    /// The draw's program and geometry, which the draw that fades with a
    /// parent's image draws too.
    shader: ShaderKey,
    geometry: RasterGeometry,
    /// While the tile fades with a parent's image, the draw that blends with
    /// it, with the image's id.
    faded: Option<(ImageId, Mesh)>,
}

impl RenderRasterLayer {
    /// The texture of `data`'s image, with mips if `mipmapped`, and with
    /// `sampler`: `previous`'s, if that is of the same image, or a new one.
    fn texture(
        previous: Option<ImageDraw>,
        sampler: SamplerState,
        mipmapped: bool,
        res: &mut Resources<'_>,
        data: RasterTile<'_>,
    ) -> Texture {
        match previous {
            Some(previous) if previous.image == data.id() => {
                res.set_sampler(&previous.texture, sampler);
                previous.texture
            }
            _ => {
                let image = Rc::new(data.image().clone());
                if mipmapped { res.mipmapped_image_texture(image, sampler) } else { res.image_texture(image, sampler) }
            }
        }
    }

    /// How the draws of the layer of `values` composite onto the frame: as
    /// one surface, for a `raster-layer-blend` other than `normal`.
    fn composite(values: &LayerValues<Raster>) -> Option<Composite> {
        let paint = &values.evaluated.paint;
        Composite::of(1.0, *paint.raster_layer_blend.uniform())
    }

    /// The sampler of the layer's tile textures for the evaluated
    /// properties of `values`, of textures with mips if `mipmapped`. A
    /// linear one reads their mips, anisotropically, so that a tile seen at a
    /// pitch, or smaller than its texture, doesn't alias. A nearest one reads
    /// their first level only, as a sampler's one filter is its minifying
    /// one too.
    fn sampler_state(values: &LayerValues<Raster>, mipmapped: bool) -> SamplerState {
        let evaluated = &values.evaluated.paint;
        // Either property asking for Nearest draws Nearest.
        let nearest = *evaluated.raster_resampling.uniform() == RasterResamplingType::Nearest
            || *evaluated.resampling.uniform() == ResamplingType::Nearest;
        SamplerState {
            filter: if nearest { TextureFilterType::Nearest } else { TextureFilterType::Linear },
            wrap_u: TextureWrapType::Clamp,
            wrap_v: TextureWrapType::Clamp,
            max_anisotropy: MAX_ANISOTROPY,
            mipmapped: mipmapped && !nearest,
        }
    }
}

impl RenderRasterLayer {
    /// The block and the projection of a draw of `tile_id`, which fades as
    /// `fade` says.
    fn uniforms(tile_id: &UnwrappedTileID, fade: Fade, frame: &LayerFrame<'_>) -> (RasterDrawableUBO, ProjectionUBO) {
        let projection = tile_projection(
            tile_id,
            frame,
            TileTransform { pixel_aligned: !frame.camera_moving, ..TileTransform::NONE },
        );
        let drawable = RasterDrawableUBO {
            matrix: projection.fallback_matrix.as_mat4().to_cols_array(),
            tl_parent: fade.tl_parent,
            scale_parent: fade.scale_parent,
            fade_t: fade.fade_t,
            fade_opacity: fade.opacity,
            ..Default::default()
        };
        (drawable, projection.ubo())
    }

    /// The texture of `image`, the image of the tile `parent` that a tile
    /// fades with: the layer's own of the tile, if it keeps one of the
    /// image, or one it keeps for the frame's fades.
    fn parent_texture(
        &mut self,
        cx: &mut PrepareCx<'_, '_, Self>,
        parent: OverscaledTileID,
        image: RasterTile<'_>,
    ) -> Texture {
        if let Some(kept) = cx.tiles.get_mut(&parent).filter(|kept| kept.image == image.id()) {
            return kept.texture.clone();
        }
        let mipmapped = matches!(image, RasterTile::Tile(_));
        let sampler = Self::sampler_state(cx.values, mipmapped);
        let texture = self
            .parent_textures
            .entry(image.id())
            .or_insert_with(|| Self::texture(None, sampler, mipmapped, &mut cx.res, image))
            .clone();
        cx.res.set_sampler(&texture, sampler);
        texture
    }

    /// Gives the frame's draws of the layer of `values`, in `group`, what
    /// they share: how they composite, and their block, which puts their
    /// vertices on `quad`.
    fn share_frame_draws(values: &LayerValues<Raster>, group: &mut Group, quad: &ImageQuad) {
        let composite = Self::composite(values);
        let evaluated = &values.evaluated.paint;
        let props = RasterEvaluatedPropsUBO {
            spin_weights: spin_weights(*evaluated.raster_hue_rotate.uniform()),
            buffer_scale: 1.0,
            opacity: *evaluated.raster_opacity.uniform(),
            brightness_low: *evaluated.raster_brightness_min.uniform(),
            brightness_high: *evaluated.raster_brightness_max.uniform(),
            saturation_factor: saturation_factor(*evaluated.raster_saturation.uniform()),
            contrast_factor: contrast_factor(*evaluated.raster_contrast.uniform()),
            pad1: 0.0,
            pad2: 0.0,
            coords_top: quad.coords_top,
            coords_bottom: quad.coords_bottom,
            image_warp: quad.warp,
        };
        group.composite(composite);
        group.block(&props);
    }
}

/// Pushes the frame's draw of the tile `tile_id` with `mesh`, a draw the
/// layer keeps of it, which fades as `fade` says, into `group`.
fn raster_draw(mesh: &Mesh, tile_id: OverscaledTileID, fade: Fade, frame: &LayerFrame<'_>, group: &mut Group) {
    let draw = Draw { order: mesh.seq(), ..Draw::DEFAULT };
    let (drawable, projection) = RenderRasterLayer::uniforms(&tile_id.to_unwrapped(), fade, frame);
    group.push_at(mesh, tile_id, &projection, draw, drawable);
}

/// How a draw of a tile fades: how much of its parent's image it shows,
/// where the tile is in the parent's texture, and its opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fade {
    fade_t: f32,
    tl_parent: [f32; 2],
    scale_parent: f32,
    opacity: f32,
}

impl Fade {
    /// A draw that shows only its tile's image.
    const NONE: Fade = Fade { fade_t: 0.0, tl_parent: [0.0, 0.0], scale_parent: 1.0, opacity: 1.0 };

    /// The fade of `tile` that shows `shown` of it: blended with `parent`'s
    /// image, or as its opacity without a parent.
    fn new(tile: &OverscaledTileID, parent: Option<&OverscaledTileID>, shown: f32) -> Fade {
        let Some(parent) = parent else {
            return Fade { opacity: shown, ..Fade::NONE };
        };
        let (tile, parent) = (&tile.canonical, &parent.canonical);
        let levels = u32::from(tile.z.saturating_sub(parent.z));
        let scale = 0.5f32.powi(levels as i32);
        let corner = |at: u32, parent_at: u32| at.saturating_sub(parent_at << levels) as f32 * scale;
        Fade {
            fade_t: 1.0 - shown,
            tl_parent: [corner(tile.x, parent.x), corner(tile.y, parent.y)],
            scale_parent: scale,
            opacity: 1.0,
        }
    }
}

fn spin_weights(spin: f32) -> [f32; 4] {
    let spin = mln_style::math::deg2radf(spin);
    let s = spin.sin();
    let c = spin.cos();
    let sqrt3 = 3.0f32.sqrt();
    [(2.0 * c + 1.0) / 3.0, (-sqrt3 * s - c + 1.0) / 3.0, (sqrt3 * s - c + 1.0) / 3.0, 0.0]
}

fn saturation_factor(saturation: f32) -> f32 {
    if saturation > 0.0 { 1.0 - 1.0 / (1.001 - saturation) } else { -saturation }
}

fn contrast_factor(contrast: f32) -> f32 {
    if contrast > 0.0 { 1.0 / (1.0 - contrast) } else { 1.0 + contrast }
}

/// The geometry of a raster draw: `vertex_count` vertices of `vertices`,
/// and `ranges` of `indexes`.
#[derive(Clone)]
struct RasterGeometry {
    vertices: VertexBuffer,
    vertex_count: usize,
    indexes: IndexBuffer,
    ranges: Vec<DrawRange>,
}

/// The mesh of a raster draw of `geometry` with `shader`, which binds
/// `texture` as its first image and `parent`, the image it fades with, as
/// its second.
fn new_mesh(
    res: &mut Resources<'_>,
    shader: &ShaderKey,
    geometry: &RasterGeometry,
    texture: &Texture,
    parent: &Texture,
) -> Mesh {
    let mut textures = Textures::default();
    textures[IMAGE0_SLOT] = Some(texture.clone());
    textures[IMAGE1_SLOT] = Some(parent.clone());
    let RasterGeometry { vertices, vertex_count, indexes, ranges } = geometry.clone();
    res.mesh(MeshDesc {
        shader: shader.clone(),
        color_mode: ColorMode::alpha_blended(),
        cull_face_mode: CullFaceMode::disabled(),
        mode: DrawMode::Triangles(),
        vertices: vec![VertexBinding::of::<RasterLayoutVertex>(&vertices)],
        vertex_count,
        instances: None,
        indexes,
        ranges,
        textures,
    })
}

impl Layer for RenderRasterLayer {
    type Style = Raster;
    type Input = RasterTiles;
    type Tile = ImageDraw;
    const TERRAIN: OnTerrain = OnTerrain::Drapes;

    fn new(_values: &LayerValues<Raster>) -> Self {
        RenderRasterLayer {
            static_geometry: None,
            globe_meshes: GlobeTileMeshCache::new(),
            parent_textures: HashMap::default(),
        }
    }

    fn tile_fade(values: &EvaluatedLayer<Raster>) -> Duration {
        let milliseconds = f64::from(values.paint.raster_fade_duration.uniform().max(0.0));
        Duration::try_from_secs_f64(milliseconds / 1000.0).unwrap_or(Duration::MAX)
    }

    fn evaluate(&mut self, cx: EvaluateCx<'_, Self>) -> Evaluation {
        let evaluated = &*cx.evaluated;
        if *evaluated.paint.raster_opacity.uniform() > 0.0 {
            Evaluation { drapes_by_zoom: false, ..Evaluation::TRANSLUCENT }
        } else {
            Evaluation::NONE
        }
    }

    /// The draw of a tile's image, with the texture of the tile's previous
    /// value where that is of the same image; none for an image source's
    /// image that has no mesh yet.
    fn tile(
        &mut self,
        cx: &mut TileCx<'_, '_, Self>,
        tile: FrameTile<'_, RenderRasterLayer>,
        data: TileData<'_, RenderRasterLayer>,
        previous: Option<ImageDraw>,
    ) -> Option<ImageDraw> {
        let mipmapped = matches!(data, RasterTile::Tile(_));
        let sampler = Self::sampler_state(cx.values, mipmapped);
        let res = &mut cx.res;
        let raster_shader = res.shader_key(&programs::RASTER, Uniforms::default(), cx.base.projection_variant);
        let static_geometry = self.static_geometry.get_or_insert_with(|| StaticGeometry::new(res));
        let tile_id = tile.draw_id();
        let draw_geometry = match data {
            // An image source's image draws on its mesh, once it has one.
            RasterTile::Image(image) => {
                let mesh = image.mesh()?;
                RasterGeometry {
                    vertices: mesh.vertices.clone(),
                    vertex_count: mesh.vertices.count(),
                    indexes: mesh.indexes.clone(),
                    ranges: vec![mesh.range],
                }
            }
            // A masked tile draws its mask's quads, and a whole one the
            // static quad over the tile's extent. On the globe, the draw is
            // the pole-capped grid of what the mask keeps.
            RasterTile::Tile(raster) => {
                let mask = raster.masking.mask();
                if cx.base.projection_variant == ProjectionVariant::Globe {
                    let globe_mesh = self.globe_meshes.get(res, &tile_id.canonical, mask, RasterLayoutVertex::new);
                    RasterGeometry {
                        vertices: globe_mesh.vertices.clone(),
                        vertex_count: globe_mesh.vertices.count(),
                        indexes: globe_mesh.indexes.clone(),
                        ranges: globe_mesh.ranges.clone(),
                    }
                } else {
                    let static_quad = |vertex_count, ranges| RasterGeometry {
                        vertices: static_geometry.vertices.clone(),
                        vertex_count,
                        indexes: static_geometry.indexes.clone(),
                        ranges,
                    };
                    match StoredQuads::of_mask(res, mask) {
                        MaskQuads::Quads(quads) => {
                            let vertex_count = quads.vertices.count();
                            RasterGeometry {
                                vertices: quads.vertices,
                                vertex_count,
                                indexes: quads.indexes,
                                ranges: quads.ranges,
                            }
                        }
                        MaskQuads::Whole => static_quad(4, vec![QUAD_RANGE]),
                        MaskQuads::Nothing => static_quad(0, Vec::new()),
                    }
                }
            }
        };
        let texture = Self::texture(previous, sampler, mipmapped, res, data);
        let mesh = new_mesh(res, &raster_shader, &draw_geometry, &texture, &texture);
        Some(ImageDraw {
            mesh,
            image: data.id(),
            texture,
            mipmapped,
            shader: raster_shader,
            geometry: draw_geometry,
            faded: None,
        })
    }

    /// Pushes the frame's draws of the layer, one of each of its tiles,
    /// which put the tiles' vertices on their source's quad.
    fn prepare(
        &mut self,
        cx: &mut PrepareCx<'_, '_, Self>,
        render_tiles: &[FrameTile<'_, RenderRasterLayer>],
        out: &mut Draws,
    ) {
        if cx.base.projection_variant == ProjectionVariant::Mercator {
            self.globe_meshes.clear();
        }
        let duration = Self::tile_fade(&cx.values.evaluated);
        let mut parent_images = Vec::new();
        for tile in render_tiles {
            let fade = tile.fade();
            let parent = fade.and_then(TileFade::parent).map(|(id, data)| {
                parent_images.push(data.id());
                (id, data.id(), self.parent_texture(cx, id, data))
            });
            let Some(kept) = cx.tiles.get_mut(&tile.id()) else {
                continue;
            };
            // Kept draws keep their textures, so a changed filter is applied
            // to the textures themselves.
            cx.res.set_sampler(&kept.texture, Self::sampler_state(cx.values, kept.mipmapped));
            let fade = fade.map_or(Fade::NONE, |fade| {
                Fade::new(&tile.id(), parent.as_ref().map(|(id, ..)| id), fade.shown(duration))
            });
            let mesh = match parent {
                Some((_, image, texture)) if fade.fade_t > 0.0 => {
                    if kept.faded.as_ref().is_some_and(|(faded, _)| *faded != image) {
                        kept.faded = None;
                    }
                    let res = &mut cx.res;
                    let (shader, geometry, own) = (&kept.shader, &kept.geometry, &kept.texture);
                    &kept.faded.get_or_insert_with(|| (image, new_mesh(res, shader, geometry, own, &texture))).1
                }
                _ => {
                    kept.faded = None;
                    &kept.mesh
                }
            };
            raster_draw(mesh, tile.draw_id(), fade, cx.frame, out.main());
        }
        self.parent_textures.retain(|image, _| parent_images.contains(image));

        let quad = render_tiles.iter().find_map(|tile| tile.data()).map_or(ImageQuad::TILE, RasterTile::quad);
        Self::share_frame_draws(cx.values, out.main(), &quad);
    }
}
