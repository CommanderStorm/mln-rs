//! Where a layer's draws of a tile put its geometry, worked out on the CPU as
//! the shaders work it out: the tile's [`ProjectionData`] in a frame
//! ([`tile_projection`]), the block that programs read it from
//! ([`ProjectionData::ubo`]), the scale of extrusions on the globe
//! ([`globe_extrude_scale`]), and the clip depth of 3D layers on OpenGL
//! ([`zero_to_one_clip_z`]).

use glam::{DMat4, DVec2, DVec3, Vec2};
use mln_gfx::shaders::layer_ubo::ProjectionUBO;
use mln_style::constants::EXTENT;
use mln_style::hash::HashMap;
use mln_style::types::TranslateAnchorType;
use parking_lot::Mutex;

pub use crate::camera::ProjectionData;
use crate::camera::View;
use crate::draw::draws::LayerFrame;
use crate::geo::constants::M2PI;
use crate::render::paint_parameters::TransformParameters;
use crate::render::tile::RenderTile;
use crate::tile::UnwrappedTileID;

/// How a draw places a tile's geometry: moved by a layer's translate
/// property, and projected with one of the frame's projection matrices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileTransform {
    /// The pixels the geometry moves by (a `*-translate` property), along
    /// the axes that `anchor` says (its `*-translate-anchor`).
    pub translate: [f32; 2],
    pub anchor: TranslateAnchorType,
    /// Projects with the matrix whose near plane is further out, for the
    /// depth precision of 3D layers.
    pub near_clipped: bool,
    /// Projects with the matrix that aligns the tile to whole pixels, for
    /// crisp images while the camera stands still. It wins over
    /// `near_clipped`.
    pub pixel_aligned: bool,
}

impl TileTransform {
    /// The tile as it is, projected with the frame's matrix.
    pub const NONE: TileTransform = TileTransform {
        translate: [0.0, 0.0],
        anchor: TranslateAnchorType::Viewport,
        near_clipped: false,
        pixel_aligned: false,
    };
}

impl Default for TileTransform {
    fn default() -> Self {
        TileTransform::NONE
    }
}

/// The projection of the tile `tile_id` in `frame`, with its geometry placed
/// as `transform` says. The frame works out each tile's projection for each
/// transform once, for all of its layers.
#[must_use]
pub fn tile_projection(tile_id: &UnwrappedTileID, frame: &LayerFrame<'_>, transform: TileTransform) -> ProjectionData {
    let make = || {
        let matrix = tile_matrix(tile_id, frame.view, frame.transform_params, &transform);
        let mut data = frame.view.projection_data_for_matrix(tile_id, &matrix);
        let translate = RenderTile::tile_unit_translation(tile_id, transform.translate, transform.anchor, frame.view);
        data.translate = DVec2::new(f64::from(translate[0]), f64::from(translate[1]));
        // A draw's depth range keeps the layers apart, so the shader's depth
        // offset stays 0.
        data
    };
    frame.transform_params.tile_projections.get_or_make(tile_id, &transform, make)
}

/// The tile projections that the layers of a frame's transform asked for,
/// by tile and [`TileTransform`]. A transform's projection matrices and view
/// don't change, so neither do they.
#[derive(Default)]
pub(crate) struct TileProjections(Mutex<HashMap<(UnwrappedTileID, TransformKey), ProjectionData>>);

impl TileProjections {
    /// No projections, in the storage of `self`'s, for the transform of
    /// another frame.
    pub(crate) fn recycle(self) -> TileProjections {
        let mut projections = self.0.into_inner();
        projections.clear();
        TileProjections(Mutex::new(projections))
    }

    /// The projection of `tile_id` placed as `transform` says, made by
    /// `make` the first time it is asked for.
    fn get_or_make(
        &self,
        tile_id: &UnwrappedTileID,
        transform: &TileTransform,
        make: impl FnOnce() -> ProjectionData,
    ) -> ProjectionData {
        *self.0.lock().entry((*tile_id, TransformKey::of(transform))).or_insert_with(make)
    }
}

/// A [`TileTransform`] as a key: its translate by its bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TransformKey {
    translate: [u32; 2],
    anchor: TranslateAnchorType,
    near_clipped: bool,
    pixel_aligned: bool,
}

impl TransformKey {
    fn of(transform: &TileTransform) -> TransformKey {
        TransformKey {
            translate: transform.translate.map(f32::to_bits),
            anchor: transform.anchor,
            near_clipped: transform.near_clipped,
            pixel_aligned: transform.pixel_aligned,
        }
    }
}

impl ProjectionData {
    /// The block that a program reads the projection from.
    #[must_use]
    pub fn ubo(&self) -> ProjectionUBO {
        // The anchor's offset goes into the matrix in f64, where the camera's
        // large translation cancels it exactly; the anchor is zero on
        // Mercator.
        let anchor = self.sphere_anchor;
        let plane = self.clipping_plane;
        ProjectionUBO {
            matrix: cast_matrix(&(self.main_matrix * DMat4::from_translation(anchor))),
            fallback_matrix: cast_matrix(&self.fallback_matrix),
            tile_mercator_coords: self.tile_mercator_coords.as_vec4().to_array(),
            clipping_plane: self.clipping_plane.as_vec4().to_array(),
            projection_transition: self.projection_transition as f32,
            depth_offset: self.depth_offset as f32,
            translate: self.translate.as_vec2().to_array(),
            anchor: anchor.extend(anchor.dot(plane.truncate()) + plane.w).as_vec4().to_array(),
            anchor_angles: self.sphere_anchor_angles.as_vec4().to_array(),
        }
    }
}

/// The radians of the sphere that a pixel of what is aligned with the map
/// spans on the globe in `view`, for the draws of `tile_id`, which extrude
/// it there from its center: the same everywhere on the globe, at the
/// center's scale ([`Projection::map_aligned_scale`]).
///
/// [`Projection::map_aligned_scale`]: crate::camera::Projection::map_aligned_scale
#[must_use]
pub fn globe_extrude_scale(view: &View, tile_id: &UnwrappedTileID) -> f32 {
    (f64::from(tile_id.pixels_to_tile_units(1.0, view.zoom() as f32))
        / (f64::from(EXTENT) * (1u64 << tile_id.canonical.z) as f64)
        * M2PI
        * view.projection().map_aligned_scale(view)) as f32
}

/// Makes a 3D layer's OpenGL matrix clip and write depth as Metal, Vulkan,
/// D3D12 and WebGPU do with it: clip z from -w to w becomes `2z - w`, so that
/// OpenGL clips what was below 0 and writes the depth range times the old z
/// over w.
pub fn zero_to_one_clip_z(matrix: &mut DMat4) {
    matrix.set_row(2, 2.0 * matrix.row(2) - matrix.row(3));
}

/// Applies optional clip-space `depth_setback` (`z + setback * w`) and, when
/// `volume_depth` is true on a `NegativeOneToOne` non-globe backend, remaps
/// clip-Z to `[0, 1]` parity with Metal/Vulkan/WebGPU.
pub fn apply_volume_depth(data: &mut ProjectionData, frame: &LayerFrame<'_>, volume_depth: bool, depth_setback: f32) {
    if depth_setback != 0.0 {
        let setback = f64::from(depth_setback);
        for matrix in [&mut data.main_matrix, &mut data.fallback_matrix] {
            matrix.set_row(2, matrix.row(2) + setback * matrix.row(3));
        }
    }
    if volume_depth && frame.clip_depth == crate::camera::ClipDepthRange::NegativeOneToOne && !frame.view.is_globe() {
        zero_to_one_clip_z(&mut data.main_matrix);
        zero_to_one_clip_z(&mut data.fallback_matrix);
    }
}

/// Computes a column-major world-to-clip matrix in `f64` relative to
/// `origin_world` (`[world_x, world_y, altitude_m]`) before casting to `f32`.
///
/// Accounts for viewport padding, center altitude, roll, FOV, and (when
/// `volume_depth` is true) OpenGL `[0, 1]` clip-Z remapping.
#[must_use]
pub fn camera_relative_projection(frame: &LayerFrame<'_>, origin_world: [f64; 3], volume_depth: bool) -> [f32; 16] {
    let state = frame.view;
    let world_size = crate::geo::projection::Projection::world_size(state.scale());
    let proj_matrix = if frame.terrain {
        frame.transform_params.proj_matrix
    } else {
        frame.transform_params.near_clipped_proj_matrix
    };
    let mut matrix = proj_matrix
        * DMat4::from_scale(DVec3::new(world_size, world_size, 1.0))
        * DMat4::from_translation(DVec3::from_array(origin_world));
    if volume_depth && frame.clip_depth == crate::camera::ClipDepthRange::NegativeOneToOne && !state.is_globe() {
        zero_to_one_clip_z(&mut matrix);
    }
    cast_matrix(&matrix)
}

/// The matrix that draws geometry of the tile `tile_id` in `view`, placed
/// as `transform` says, projected with the matrices of `transform_params`.
fn tile_matrix(
    tile_id: &UnwrappedTileID,
    view: &View,
    transform_params: &TransformParameters,
    transform: &TileTransform,
) -> DMat4 {
    // The near-clipped matrix moves the near plane further out, for the
    // depth buffer's precision.
    let projection = if transform.pixel_aligned {
        &transform_params.aligned_proj_matrix
    } else if transform.near_clipped {
        &transform_params.near_clipped_proj_matrix
    } else {
        &transform_params.proj_matrix
    };
    let matrix = *projection * view.tile_matrix(tile_id);
    let [x, y] = transform.translate;
    if x == 0.0 && y == 0.0 {
        return matrix;
    }
    let angle = if transform.anchor == TranslateAnchorType::Viewport { (-view.angle()) as f32 } else { 0.0 };
    let translate = Vec2::from_angle(angle).rotate(Vec2::new(x, y));
    let zoom = view.zoom() as f32;
    let offset = DVec3::new(
        f64::from(tile_id.pixels_to_tile_units(translate.x, zoom)),
        f64::from(tile_id.pixels_to_tile_units(translate.y, zoom)),
        0.0,
    );
    matrix * DMat4::from_translation(offset)
}

/// `m` as the column-major `f32`s that a block's matrix holds.
fn cast_matrix(m: &DMat4) -> [f32; 16] {
    m.as_mat4().to_cols_array()
}
