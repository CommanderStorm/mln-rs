// An image source draws one image, stretched over the quad of its
// coordinates, in the tiles that the quad covers: its render tiles, one in
// each world copy it draws in, which all show its one image tile.

use std::sync::Arc;

use mln_style::bitmap::PremultipliedImage;
use mln_style::crs::{WorldBox, WorldMapping};
use mln_style::feature::GeometryCoordinates;
use mln_style::geo::LatLngBounds;
use mln_style::geometry::Point;
use mln_style::range::Range;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::{Source, constants};

use crate::camera::tile_coordinate::TileCoordinatePoint;
use crate::draw::context::Context;
use crate::draw::identity::SimpleIdentity;
use crate::draw::indexes::{IndexBuffer, Indexes};
use crate::draw::range::DrawRange;
use crate::draw::vertices::VertexBuffer;
use crate::layer::layer_drawing::MadeFrom;
use crate::layer::layer_type::ErasedEvaluatedLayer;
use crate::log_target;
use crate::render::tile::{RenderTile, TileContent};
use crate::source::render_source::{RenderSource, RenderSourceBase, RenderTileParameters, TileOrder};
use crate::source::{ImageOf, SourceImage};
use crate::tile::UnwrappedTileID;
use crate::tile::tile_range::TileRange;
use crate::tile_store::store::TileStore;
use crate::tile_store::tile_cover::{TileCoverParameters, tile_cover, tile_cover_bounds};
use crate::tile_store::tile_parameters::TileParameters;

// The mapping from the unit square onto the image's corners: the perspective
// terms of the projective warp and how far it is blended towards the
// bilinear one, as the "auto" warp blends them, after Heckbert,
// "Fundamentals of Texture Mapping and Image Warping" (1989), 2.2.3 and A.2.
#[derive(Clone, Copy, Debug)]
struct ImageWarp {
    perspective_x: f64,
    perspective_y: f64,
    blend: f64,
}

impl Default for ImageWarp {
    fn default() -> Self {
        ImageWarp { perspective_x: 0.0, perspective_y: 0.0, blend: 1.0 }
    }
}

/// The cells across a side of the grid that draws a warp blended towards
/// the bilinear one.
const BLENDED_WARP_CELLS: u32 = 16;

fn is_parallelogram(corners: &GeometryCoordinates) -> bool {
    let [top_left, top_right, bottom_right, bottom_left] =
        [corners[0], corners[1], corners[2], corners[3]].map(|p| (i32::from(p.x), i32::from(p.y)));
    top_left.0 + bottom_right.0 == top_right.0 + bottom_left.0
        && top_left.1 + bottom_right.1 == top_right.1 + bottom_left.1
}

/// The corner of a concave quad of `corners` (top left, top right, bottom
/// right, bottom left) that points into it, by its index; `None` for a
/// quad that isn't concave.
fn concave_corner(corners: &GeometryCoordinates) -> Option<usize> {
    let point = |i: usize| (i64::from(corners[i % 4].x), i64::from(corners[i % 4].y));
    // Which way the outline turns at each corner: a concave quad turns
    // against the other three at one.
    let turns = [0, 1, 2, 3].map(|i| {
        let ((ax, ay), (bx, by), (cx, cy)) = (point(i + 3), point(i), point(i + 1));
        ((bx - ax) * (cy - by) - (by - ay) * (cx - bx)).signum()
    });
    (0..4).find(|&i| turns[i] != 0 && (0..4).all(|j| j == i || turns[j] == -turns[i]))
}

fn image_warp(corners: &GeometryCoordinates) -> ImageWarp {
    const PROJECTIVE_FORESHORTENING: f64 = 4.0;
    const BILINEAR_FORESHORTENING: f64 = 512.0;
    // A parallelogram is warped affinely either way.
    if is_parallelogram(corners) {
        return ImageWarp::default();
    }
    let top_left = corners[0];
    let top_right = corners[1];
    let bottom_right = corners[2];
    let bottom_left = corners[3];
    let (tl_x, tl_y) = (i32::from(top_left.x), i32::from(top_left.y));
    let (tr_x, tr_y) = (i32::from(top_right.x), i32::from(top_right.y));
    let (br_x, br_y) = (i32::from(bottom_right.x), i32::from(bottom_right.y));
    let (bl_x, bl_y) = (i32::from(bottom_left.x), i32::from(bottom_left.y));
    let sum_x = f64::from(tl_x - tr_x + br_x - bl_x);
    let sum_y = f64::from(tl_y - tr_y + br_y - bl_y);
    let right_x = f64::from(tr_x - br_x);
    let right_y = f64::from(tr_y - br_y);
    let down_x = f64::from(bl_x - br_x);
    let down_y = f64::from(bl_y - br_y);
    let determinant = right_x * down_y - right_y * down_x;
    let perspective_x = (sum_x * down_y - down_x * sum_y) / determinant;
    let perspective_y = (right_x * sum_y - sum_x * right_y) / determinant;
    // The homogeneous denominator at the four corners, normalized to one at
    // the top left; its spread is the foreshortening, and it stays finite
    // and positive only while the quad is a perspective view of the image.
    let denominators = [1.0, 1.0 + perspective_x, 1.0 + perspective_x + perspective_y, 1.0 + perspective_y];
    // The first largest and smallest, which comparisons with a NaN keep.
    let mut largest = denominators[0];
    let mut smallest = denominators[0];
    for &denominator in &denominators[1..] {
        if largest < denominator {
            largest = denominator;
        }
        if denominator < smallest {
            smallest = denominator;
        }
    }
    let foreshortening = largest / smallest;
    let blend_term = (1.0 - PROJECTIVE_FORESHORTENING / foreshortening)
        / (1.0 - PROJECTIVE_FORESHORTENING / BILINEAR_FORESHORTENING);
    let blend = if 0.0 < blend_term { blend_term } else { 0.0 };
    if !foreshortening.is_finite() || foreshortening < 1.0 || foreshortening > BILINEAR_FORESHORTENING || blend >= 1.0 {
        return ImageWarp::default();
    }
    ImageWarp { perspective_x, perspective_y, blend }
}

/// Where the raster shader puts the unit square that a draw's vertices span
/// (0 to `EXTENT` on both axes), in its tile's units: onto the quad of four
/// corners, warped by an `ImageWarp`. The shader evaluates the warp per
/// vertex and interpolates the texture coordinates projectively, so a
/// projective warp draws exactly on two triangles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageQuad {
    /// The top left corner's x and y, and the top right's.
    pub coords_top: [f32; 4],
    /// The bottom left corner's x and y, and the bottom right's.
    pub coords_bottom: [f32; 4],
    /// The warp's perspective terms and its blend towards the bilinear warp,
    /// then padding.
    pub warp: [f32; 4],
}

impl ImageQuad {
    /// The quad of a tile itself, which draws the vertices where they are.
    pub const TILE: ImageQuad = {
        let extent = constants::EXTENT as f32;
        ImageQuad {
            coords_top: [0.0, 0.0, extent, 0.0],
            coords_bottom: [0.0, extent, extent, extent],
            warp: [0.0, 0.0, 1.0, 0.0],
        }
    };

    fn new(corners: &GeometryCoordinates, warp: &ImageWarp) -> ImageQuad {
        let [top_left, top_right, bottom_right, bottom_left] =
            [corners[0], corners[1], corners[2], corners[3]].map(|p| [f32::from(p.x), f32::from(p.y)]);
        ImageQuad {
            coords_top: [top_left[0], top_left[1], top_right[0], top_right[1]],
            coords_bottom: [bottom_left[0], bottom_left[1], bottom_right[0], bottom_right[1]],
            warp: [warp.perspective_x as f32, warp.perspective_y as f32, warp.blend as f32, 0.0],
        }
    }
}

fn to_vertex_coordinate(value: f64) -> i16 {
    mln_style::math::clamp_f64(value.round(), f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

/// The tiles at `zoom` that the rectangle from `min` to `max` in `world`
/// reaches into, row by row from its top left: none for a rectangle outside
/// `world.valid_world_box()`. When `world.wraps()` is true, horizontal columns
/// keep their world-copy offset (`UnwrappedTileID::wrap`) across world copies
/// rather than clipping to `[0, 1]`.
fn world_square_cover(
    world: &WorldMapping,
    min: TileCoordinatePoint,
    max: TileCoordinatePoint,
    zoom: u8,
) -> Vec<UnwrappedTileID> {
    let tiles = TileRange::from_world_box_for(world, &WorldBox { min, max }, zoom, zoom);
    if tiles.zoom_range.min > tiles.zoom_range.max {
        return Vec::new();
    }
    let rows = tiles.range.min.y..=tiles.range.max.y;
    if !world.wraps() {
        let columns = tiles.range.min.x..=tiles.range.max.x;
        return rows
            .flat_map(|y| columns.clone().map(move |x| UnwrappedTileID::new(zoom, i64::from(x), i64::from(y))))
            .collect();
    }
    let scale = 2.0f64.powi(i32::from(zoom));
    let first_x = (min.x * scale).floor();
    let last_x = if min.x < max.x { ((max.x * scale).ceil() - 1.0).max(first_x) } else { first_x };
    let first_wrap = (first_x / scale).floor();
    let last_wrap = (last_x / scale).floor();
    if !(first_x.is_finite() && last_x.is_finite())
        || first_wrap < f64::from(i16::MIN)
        || last_wrap > f64::from(i16::MAX)
    {
        return Vec::new();
    }
    let (first_x, last_x) = (first_x as i64, last_x as i64);
    rows.flat_map(|y| (first_x..=last_x).map(move |x| UnwrappedTileID::new(zoom, x, i64::from(y)))).collect()
}

// The unit square as a grid of `cells` x `cells`, textured edge to edge,
// which the raster shader puts on the image's quad, each cell split along
// its diagonal from the top right, or from the top left if `from_top_left`.
fn build_image_mesh(tile: &mut ImageTile, cells: u32, from_top_left: bool) {
    let rows = cells + 1;
    let extent = constants::EXTENT as u32;
    let mut vertices = Vec::with_capacity((rows * rows) as usize);
    for j in 0..rows {
        for i in 0..rows {
            let (x, y) = ((i * extent / cells) as u16, (j * extent / cells) as u16);
            vertices.push(RasterLayoutVertex::new(Point::new(x as i16, y as i16), Point::new(x, y)));
        }
    }
    let mut indices: Vec<u16> = Vec::with_capacity((cells * cells * 6) as usize);
    for j in 0..cells {
        for i in 0..cells {
            let top_left = (j * rows + i) as u16;
            let top_right = top_left.wrapping_add(1);
            let bottom_left = top_left.wrapping_add(rows as u16);
            let bottom_right = bottom_left.wrapping_add(1);
            if from_top_left {
                indices.extend_from_slice(&[top_left, top_right, bottom_right]);
                indices.extend_from_slice(&[top_left, bottom_right, bottom_left]);
            } else {
                indices.extend_from_slice(&[top_left, top_right, bottom_left]);
                indices.extend_from_slice(&[top_right, bottom_left, bottom_right]);
            }
        }
    }
    tile.set_mesh(vertices, indices);
}

/// A vertex of an image source's mesh: its position in tile units (`a1`,
/// the attribute `pos`), and where it samples the image (`a2`,
/// `texture_pos`), in the same units over the image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct RasterLayoutVertex {
    pub a1: [i16; 2],
    pub a2: [u16; 2],
}

crate::vertex_attributes!(RasterLayoutVertex { a1 => "pos": Short2, a2 => "texture_pos": Short2 });

impl RasterLayoutVertex {
    /// The vertex at `p` that samples the image at `t`.
    #[must_use]
    pub fn new(p: Point<i16>, t: Point<u16>) -> RasterLayoutVertex {
        RasterLayoutVertex { a1: [p.x, p.y], a2: [t.x, t.y] }
    }
}

/// An image source's mesh in the context's stores, which the raster layers
/// that draw the source share: triangles over [`RasterLayoutVertex`]es.
pub struct ImageMesh {
    pub vertices: VertexBuffer,
    pub indexes: IndexBuffer,
    /// The draw call that draws the triangles.
    pub range: DrawRange,
}

/// Where an image tile's mesh is.
enum Mesh {
    /// It has none yet.
    None,
    /// Its vertices and indices, until their upload moves them.
    Data { vertices: Vec<RasterLayoutVertex>, indices: Vec<u16> },
    /// In the context's stores.
    Stored(ImageMesh),
}

/// What an image source shows in each of its tiles: its image, and the mesh
/// of the unit square that the image's quad puts in the tile. The raster
/// layers that draw the source share them.
pub struct ImageTile {
    id: SimpleIdentity,
    pub(crate) image: Arc<PremultipliedImage>,
    mesh: Mesh,
    /// Counts the changes of the mesh, after which the layers build their
    /// draws of the image again.
    generation: u64,
    /// The box of the quad's corners, in the tile units of the source's
    /// tiles' canonical tile: min x, min y, max x, max y.
    pub(crate) bounds: [i32; 4],
    /// Where the mesh's vertices draw, in the same units.
    pub(crate) quad: ImageQuad,
}

impl ImageTile {
    /// The tile of `image`, which it shares, without a mesh.
    #[must_use]
    fn new(image: Arc<PremultipliedImage>) -> Self {
        ImageTile {
            id: SimpleIdentity::new(),
            image,
            mesh: Mesh::None,
            generation: 0,
            bounds: [0; 4],
            quad: ImageQuad::TILE,
        }
    }

    /// The tile's identity, by which the layers keep the image's texture.
    #[must_use]
    pub(crate) fn id(&self) -> SimpleIdentity {
        self.id
    }

    /// What a layer's value of the tile is made from: its identity, with
    /// the number of times its mesh changed.
    #[must_use]
    pub(crate) fn stamp(&self) -> MadeFrom {
        (self.id, [self.generation, 0])
    }

    /// Whether the tile has a mesh.
    #[must_use]
    fn has_mesh(&self) -> bool {
        !matches!(self.mesh, Mesh::None)
    }

    /// Makes the mesh the triangles of `indices` over `vertices`.
    fn set_mesh(&mut self, vertices: Vec<RasterLayoutVertex>, indices: Vec<u16>) {
        self.mesh = Mesh::Data { vertices, indices };
        self.generation += 1;
    }

    /// The mesh in the context's stores, once its upload moved it.
    #[must_use]
    pub fn mesh(&self) -> Option<&ImageMesh> {
        match &self.mesh {
            Mesh::Stored(quads) => Some(quads),
            Mesh::Data { vertices, .. } => {
                debug_assert!(vertices.is_empty(), "an image source's mesh drawn before its upload");
                None
            }
            Mesh::None => None,
        }
    }

    /// Moves the mesh into `context`'s stores, unless it is there or there
    /// is none.
    fn upload(&mut self, context: &mut Context) {
        self.mesh = match std::mem::replace(&mut self.mesh, Mesh::None) {
            Mesh::Data { vertices, indices } if !vertices.is_empty() => {
                let range = DrawRange::indexes(indices.len());
                let vertices = context.add_vertices(vertices);
                Mesh::Stored(ImageMesh { vertices, indexes: context.add_indexes(Indexes::new(indices)), range })
            }
            mesh => mesh,
        };
    }
}

pub(crate) struct RenderImageSource {
    base: RenderSourceBase,
    /// Reads the image from each version of the source.
    image_of: ImageOf,
    tile: Option<ImageTile>,
    /// The tile the image draws in, in each world copy it draws in: one
    /// canonical tile under different wraps.
    tile_ids: Vec<UnwrappedTileID>,
    /// The tiles of `tile_ids` that the frame draws, and their order.
    render_tiles: Vec<RenderTile>,
    order: Vec<usize>,
    mesh_corners: GeometryCoordinates,
    mesh_cells: u32,
}

impl RenderImageSource {
    #[must_use]
    pub(crate) fn new(style_source: Source, image_of: ImageOf) -> Self {
        RenderImageSource {
            base: RenderSourceBase::new(style_source),
            image_of,
            tile: None,
            tile_ids: Vec::new(),
            render_tiles: Vec::new(),
            order: Vec::new(),
            mesh_corners: GeometryCoordinates::new(),
            mesh_cells: 0,
        }
    }

    /// Whether the source's image has arrived. A source without an image
    /// (one made without a url) has nothing to load, so a still render of it
    /// finishes.
    fn loaded(&self) -> bool {
        self.tile.is_some() || self.image().is_none_or(|image| image.image.is_none())
    }

    fn image(&self) -> Option<SourceImage> {
        (self.image_of)(&self.base.style_source)
    }
}

impl RenderSource for RenderImageSource {
    fn base(&self) -> &RenderSourceBase {
        &self.base
    }

    // A source that draws nowhere holds no frame back: the style tracks
    // the load of its image.
    fn is_loaded(&self, _store: &TileStore) -> bool {
        !self.base.enabled || self.loaded()
    }

    fn update(
        &mut self,
        _store: &mut TileStore,
        style_source: Source,
        _layers: &[Arc<dyn ErasedEvaluatedLayer>],
        needs_rendering: bool,
        _needs_relayout: bool,
        parameters: &TileParameters<'_>,
    ) {
        self.base.enabled = needs_rendering;
        if !needs_rendering {
            return;
        }

        let view = parameters.view;
        self.base.style_source = style_source;

        let Some(source_image) = self.image() else {
            self.base.enabled = false;
            return;
        };
        let coords = source_image.coordinates;
        let image = source_image.image;

        let Some(image) = image.filter(|image| image.valid()) else {
            self.base.enabled = false;
            return;
        };

        // Compute the z0 tile coordinates for the given LatLngs, in the world
        // the map draws in
        let world = view.world();
        let mut ne_point: TileCoordinatePoint = Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut sw_point: TileCoordinatePoint = Point::new(f64::INFINITY, f64::INFINITY);
        let mut tile_coordinates: Vec<TileCoordinatePoint> = Vec::new();
        for lat_lng in &coords {
            let point = world.world_from_lat_lng(lat_lng);
            tile_coordinates.push(point);
            sw_point.x = if point.x < sw_point.x { point.x } else { sw_point.x };
            ne_point.x = if ne_point.x < point.x { point.x } else { ne_point.x };
            sw_point.y = if point.y < sw_point.y { point.y } else { sw_point.y };
            ne_point.y = if ne_point.y < point.y { point.y } else { ne_point.y };
        }
        // A corner that a registered projection has no place for leaves the
        // image nowhere to draw.
        if !tile_coordinates.iter().all(|point| point.x.is_finite() && point.y.is_finite()) {
            self.base.enabled = false;
            return;
        }

        // Calculate the optimum zoom level to determine the tile ids to use
        // for transforms
        let dx = ne_point.x - sw_point.x;
        let dy = ne_point.y - sw_point.y;
        let d_max = if dx < dy { dy } else { dx };
        let floor = (-d_max.log2()).floor();
        let zoom = (if 0.0 < floor { floor } else { 0.0 }) as u8;

        // Only enable if the long side of the image is > 2 pixels. Resulting
        // in a display of at least 2 x 1 px image
        self.base.enabled = d_max * 2.0f64.powf(view.zoom()) * constants::TILE_SIZE_D > 2.0;
        if !self.base.enabled {
            return;
        }

        let tile_cover_ids = if world.is_mercator() {
            let mut image_bounds = LatLngBounds::hull(coords[0], coords[1]);
            image_bounds.extend(&coords[2]);
            image_bounds.extend(&coords[3]);
            tile_cover_bounds(&image_bounds, zoom)
        } else {
            // In a registered projection, the lng/lat box of the corners can
            // lie far from the image.
            world_square_cover(world, sw_point, ne_point, zoom)
        };
        self.tile_ids.clear();
        // The cover is empty, for example, when the image lies wholly outside
        // the latitudes a Web Mercator map can show (beyond about ±85.05°), or
        // outside a registered projection's world square.
        if tile_cover_ids.is_empty() {
            self.base.enabled = false;
            return;
        }
        self.tile_ids.push(tile_cover_ids[0]);

        let mut has_visible_tile = false;
        // A wrap does not move a tile on the globe, so the image draws once
        // there, in the world copy the cover chose.
        let globe = view.is_globe();
        // The image draws in each world copy whose quad overlaps the view's
        // tiles: while terrain draws, the terrain's, raised ground's too, as
        // every source covers the view then.
        let ideal_tiles = match parameters.terrain {
            Some(terrain) => terrain.tiles.iter().map(|tile| tile.id).collect(),
            None => tile_cover(
                &TileCoverParameters {
                    view: view.clone(),
                    tile_lod_min_radius: parameters.tile_lod_min_radius,
                    tile_lod_scale: parameters.tile_lod_scale,
                    tile_lod_pitch_threshold: parameters.tile_lod_pitch_threshold,
                    tile_lod_mode: parameters.tile_lod_mode,
                    requested_zoom: None,
                    round_zoom: false,
                    max_content_elevation: 0.0,
                    // The image ends at its quad's edges.
                    content_overflows: false,
                },
                view.integer_zoom(),
                Range::new(0u8, zoom),
                None,
            ),
        };
        for tile in &ideal_tiles {
            for covering_tile in &tile_cover_ids {
                if covering_tile.canonical == tile.canonical
                    || covering_tile.canonical.is_child_of(&tile.canonical)
                    || tile.canonical.is_child_of(&covering_tile.canonical)
                {
                    // The copy that puts this covering tile on the view's
                    // tile: where the quad crosses the antimeridian, the
                    // covering tile may lie in the world next to the
                    // first's, and one view tile may see two copies. A
                    // copy too many worlds from the first has no tile id.
                    let wrap = i32::from(tile.wrap) - i32::from(covering_tile.wrap) + i32::from(tile_cover_ids[0].wrap);
                    let Ok(wrap) = i16::try_from(wrap) else {
                        continue;
                    };
                    has_visible_tile = true;
                    let wrapped_tile_id = UnwrappedTileID::with_wrap(wrap, tile_cover_ids[0].canonical);
                    if globe {
                        self.tile_ids = vec![wrapped_tile_id];
                        break;
                    }
                    if !self.tile_ids.contains(&wrapped_tile_id) {
                        self.tile_ids.push(wrapped_tile_id);
                    }
                }
            }
            if globe && has_visible_tile {
                break;
            }
        }

        self.base.enabled = has_visible_tile;
        if !self.base.enabled {
            return;
        }

        // The corners in the units of the cover's first tile, rounded to the
        // nearest unit, so that an edge falls on the pixels the render
        // tests' expected images draw it on.
        let tile = tile_cover_ids[0];
        let scale = 2.0f64.powi(i32::from(tile.canonical.z));
        let extent = f64::from(constants::EXTENT);
        let geom_coords: GeometryCoordinates = tile_coordinates
            .iter()
            .map(|point| {
                let x = point.x * scale - f64::from(tile.canonical.x) - f64::from(tile.wrap) * scale;
                let y = point.y * scale - f64::from(tile.canonical.y);
                Point::new(to_vertex_coordinate(x * extent), to_vertex_coordinate(y * extent))
            })
            .collect();

        // A changed image gets a new tile, whose id tells the layers to make
        // its texture.
        let tile = match &mut self.tile {
            Some(tile) if Arc::ptr_eq(&tile.image, &image) => tile,
            slot => slot.insert(ImageTile::new(image)),
        };

        // The globe bends the quad over the sphere with the tile mesh
        // granularity of its tile. Two triangles draw a parallelogram's
        // affine warp and a projective warp exactly; one blended towards the
        // bilinear warp is neither, and would bend along their diagonal, so
        // it draws on a grid. A concave quad's bilinear warp folds over
        // itself, out of the quad: it draws on two triangles split along the
        // diagonal inside it.
        let warp = image_warp(&geom_coords);
        let concave = concave_corner(&geom_coords);
        let cells = if view.is_globe() {
            SubdivisionGranularitySetting::globe().tile.granularity_for_zoom_level(self.tile_ids[0].canonical.z)
        } else if warp.blend > 0.0 && !is_parallelogram(&geom_coords) && concave.is_none() {
            BLENDED_WARP_CELLS
        } else {
            1
        };
        if !tile.has_mesh() || geom_coords != self.mesh_corners || cells != self.mesh_cells {
            build_image_mesh(tile, cells, matches!(concave, Some(0 | 2)));
            tile.quad = ImageQuad::new(&geom_coords, &warp);
            let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for corner in &geom_coords {
                let (x, y) = (i32::from(corner.x), i32::from(corner.y));
                bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
            }
            tile.bounds = bounds;
            self.mesh_corners = geom_coords;
            self.mesh_cells = cells;
        }
    }

    /// Makes a render tile of each tile the image draws in, once it has
    /// arrived. An image shrunk out of sight or out of view draws in none.
    fn update_render_tiles(&mut self, _store: &mut TileStore, parameters: &RenderTileParameters<'_>) {
        self.render_tiles.clear();
        self.order.clear();
        if !self.base.enabled || !self.loaded() {
            return;
        }
        for (index, id) in self.tile_ids.iter().enumerate() {
            let mut tile = RenderTile::of_tile_id(*id, id.overscale_to(id.canonical.z), false);
            tile.set_projection(parameters.transform);
            self.render_tiles.push(tile);
            self.order.push(index);
        }
    }

    /// A disabled source's tile ids and corners may be of other
    /// coordinates: it draws in no tile.
    fn release_render_data(&mut self) {
        self.render_tiles.clear();
        self.order.clear();
    }

    fn upload(&mut self, _store: &mut TileStore, context: &mut Context) {
        if let Some(tile) = &mut self.tile {
            tile.upload(context);
        }
    }

    fn render_tiles(&self) -> &[RenderTile] {
        &self.render_tiles
    }

    /// The tiles in the order they cover the image, for every order: they
    /// are copies of one tile.
    fn tile_order(&self, _order: TileOrder) -> Option<&[usize]> {
        Some(&self.order)
    }

    fn tile_contents<'a>(&'a self, _store: &'a TileStore, contents: &mut Vec<Option<TileContent<'a>>>) {
        let tile = self.tile.as_ref().map(TileContent::Image);
        contents.extend(self.render_tiles.iter().map(|_| tile));
    }

    fn dump_debug_logs(&self) {
        tracing::info!(
            target: log_target::GENERAL,
            "Image source {}: loaded {}",
            self.base.style_source.id(),
            self.loaded()
        );
    }

    fn max_zoom(&self) -> Option<u8> {
        None
    }
}

#[cfg(test)]
mod tests {
    use mln_style::crs::{Crs, CrsBounds, CrsPoint};
    use mln_style::tile_id::CanonicalTileID;

    use super::*;

    // In a registered projection, an image's tiles are those that the
    // rectangle of its corners reaches into, so that a far edge on a tile's
    // edge takes no tile past it.
    #[test]
    fn a_far_edge_on_a_tile_edge_takes_no_tile_past_it() {
        let non_wrapping = WorldMapping::new(Arc::new(Crs::identity()));
        let cover = world_square_cover(&non_wrapping, Point::new(0.25, 0.4), Point::new(0.5, 0.6), 2);
        assert_eq!(vec![UnwrappedTileID::new(2, 1, 1), UnwrappedTileID::new(2, 1, 2)], cover);
        assert_eq!(
            Vec::<UnwrappedTileID>::new(),
            world_square_cover(&non_wrapping, Point::new(1.1, 0.4), Point::new(1.2, 0.6), 2)
        );
    }

    #[test]
    fn wrapping_projection_preserves_world_copy_offsets_and_valid_rows() {
        let mut crs = Crs::identity();
        crs.name = "test:wrap-half".to_owned();
        crs.wraps = true;
        // Top half of identity's `[-90, -90]..[90, 90]` square -> world y in `[0.0, 0.5]`.
        crs.valid_bounds = CrsBounds::new(CrsPoint::new(-90.0, 0.0), CrsPoint::new(90.0, 90.0));
        assert!(crs.validate().is_ok());
        let wrapping = WorldMapping::new(Arc::new(crs));

        // Entirely past x = 1 stays in wrap = 1 rather than being dropped.
        assert_eq!(
            vec![UnwrappedTileID::with_wrap(1, CanonicalTileID::new(2, 0, 1))],
            world_square_cover(&wrapping, Point::new(1.05, 0.3), Point::new(1.15, 0.4), 2)
        );

        // Crossing the antimeridian preserves both world-copy offsets.
        assert_eq!(
            vec![
                UnwrappedTileID::with_wrap(0, CanonicalTileID::new(2, 3, 0)),
                UnwrappedTileID::with_wrap(1, CanonicalTileID::new(2, 0, 0)),
            ],
            world_square_cover(&wrapping, Point::new(0.9, 0.1), Point::new(1.1, 0.2), 2)
        );

        // Rows outside valid_bounds are still excluded.
        assert_eq!(
            Vec::<UnwrappedTileID>::new(),
            world_square_cover(&wrapping, Point::new(1.05, 0.6), Point::new(1.15, 0.7), 2)
        );
    }
}
