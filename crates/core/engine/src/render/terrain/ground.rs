//! The ground that the layers that stand on terrain stand on, and hide
//! behind, in a frame: the ground the frame's surface drew, which gives
//! their points their heights ([`TileGround`]), and the depth of that
//! ground, which the layers that hide behind it read.

use std::sync::{Arc, Weak};

use mln_gfx::gpu::{ColorAttachment, DepthStencilAttachment, Gpu, LoadOp, StoreOp, TargetFormats, TextureFormat};
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{TextureFilterType, TextureWrapType};
use mln_gfx::{AttributeDataType, Rgba, Size};

use super::elevation::TileGroundStamp;
use super::{TerrainElevation, TileGround};
use crate::draw::context::Context;
use crate::draw::objects::Mesh;
use crate::draw::resources::{GpuTexture, Resources};
use crate::draw::store::Texture;
use crate::draw::vertex::{VertexAttribute, VertexBinding};
use crate::draw::vertices::VertexBuffer;
use crate::render::paint_parameters::OpenPass;
use crate::tile::UnwrappedTileID;

/// The texel format of the ground's depth: an `f32`'s bits in RGBA8, which
/// every backend draws into and reads in a vertex stage.
const DEPTH_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

/// The format of the depth attachment the ground's pass tests, so that the
/// nearest ground stays in its texture whatever order the tiles draw in:
/// one every backend draws into, as the layer composite's.
const DEPTH_STENCIL: TextureFormat = TextureFormat::Depth24PlusStencil8;

/// The ground of a frame: the ground its surface drew, and, where a layer
/// hides behind it, the texture of its depth.
pub struct FrameGround {
    elevation: Arc<TerrainElevation>,
    depth: Option<Texture>,
}

impl FrameGround {
    /// The ground `elevation`, whose depth draws into `depth` where a layer
    /// hides behind it.
    pub(crate) fn new(elevation: Arc<TerrainElevation>, depth: Option<Texture>) -> FrameGround {
        FrameGround { elevation, depth }
    }

    /// The ground the frame drew, whose `Arc` stays the same while it does.
    pub(crate) fn elevation(&self) -> &Arc<TerrainElevation> {
        &self.elevation
    }

    /// The ground under the points of `tile`.
    #[must_use]
    pub fn tile(&self, tile: UnwrappedTileID) -> TileGround<'_> {
        TileGround::new(&self.elevation, tile)
    }

    /// The texture of the ground's depth, where a layer hides behind it:
    /// each pixel's eye distance, an `f32`'s bits, least significant byte
    /// first, 0 where no ground drew.
    #[must_use]
    pub fn depth(&self) -> Option<&Texture> {
        self.depth.as_ref()
    }
}

/// The center of the point of a vertex of a point's quad at `a1`, the
/// point's position, doubled, plus the quad's corner (`add_point_quads`).
#[must_use]
pub fn point_center(a1: [i16; 2]) -> [i16; 2] {
    a1.map(|value| value >> 1)
}

/// Inclusive `[min, max]` tile-unit bounds of a set of sampled points.
pub(crate) fn point_bounds(mut points: impl Iterator<Item = [i16; 2]>) -> ([i16; 2], [i16; 2]) {
    let Some(first) = points.next() else {
        return ([0, 0], [0, 0]);
    };
    let (mut min, mut max) = (first, first);
    for [x, y] in points {
        min[0] = min[0].min(x);
        min[1] = min[1].min(y);
        max[0] = max[0].max(x);
        max[1] = max[1].max(y);
    }
    (min, max)
}

struct CachedTileGround {
    tile: UnwrappedTileID,
    bounds: ([i16; 2], [i16; 2]),
    stamp: TileGroundStamp,
}

struct CachedGroundHeights {
    of: Weak<TerrainElevation>,
    /// Per-tile terrain coverage stamp when the caller supplies the tile and
    /// point bounds; avoids re-sampling unaffected tiles when distant terrain
    /// tiles enter or leave the cover.
    tile: Option<CachedTileGround>,
    vertices: VertexBuffer,
}

/// The heights of the ground under a draw's vertices, which an attribute or
/// storage buffer of its reads, and the ground they are of.
#[derive(Default)]
pub struct GroundHeights(Option<CachedGroundHeights>);

impl GroundHeights {
    /// Whether they are of `ground`, which stays the frame's ground while
    /// its `Arc` does.
    #[must_use]
    pub fn are_of(&self, ground: &FrameGround) -> bool {
        self.0.as_ref().is_some_and(|cached| Weak::ptr_eq(&cached.of, &Arc::downgrade(ground.elevation())))
    }

    /// Whether they are valid for `tile` under `ground`: O(1) when the global
    /// `TerrainElevation` pointer is unchanged, otherwise compares only the
    /// terrain tiles overlapping `tile`'s sampled point bounds.
    pub fn is_valid_for(&mut self, ground: &FrameGround, tile: UnwrappedTileID) -> bool {
        let Some(cached) = &mut self.0 else {
            return false;
        };
        let current = Arc::downgrade(ground.elevation());
        if Weak::ptr_eq(&cached.of, &current) {
            return cached.tile.as_ref().is_none_or(|cached| cached.tile == tile);
        }
        if let Some(cached_tile) = &cached.tile
            && cached_tile.tile == tile
            && ground.elevation().tile_stamp(tile, cached_tile.bounds) == cached_tile.stamp
        {
            cached.of = current;
            return true;
        }
        false
    }

    /// Makes them `heights`, of `ground`, through `res`: written over those
    /// they were where they fit, which their readers read still, else in a
    /// new buffer, which it returns for the readers to read.
    pub fn write(&mut self, res: &mut Resources<'_>, ground: &FrameGround, heights: &[f32]) -> Option<VertexBuffer> {
        self.write_inner(res, ground, None, heights)
    }

    /// Like [`write`](Self::write), recording the per-tile terrain coverage
    /// stamp for `tile` and the inclusive point `bounds` so future frames can
    /// skip re-sampling when only unrelated terrain tiles change.
    pub fn write_for(
        &mut self,
        res: &mut Resources<'_>,
        ground: &FrameGround,
        tile: UnwrappedTileID,
        bounds: ([i16; 2], [i16; 2]),
        heights: &[f32],
    ) -> Option<VertexBuffer> {
        let stamp = ground.elevation().tile_stamp(tile, bounds);
        self.write_inner(res, ground, Some(CachedTileGround { tile, bounds, stamp }), heights)
    }

    fn write_inner(
        &mut self,
        res: &mut Resources<'_>,
        ground: &FrameGround,
        tile: Option<CachedTileGround>,
        heights: &[f32],
    ) -> Option<VertexBuffer> {
        let of = Arc::downgrade(ground.elevation());
        if let Some(cached) = &mut self.0
            && res.update_vertices(&cached.vertices, heights)
        {
            cached.of = of;
            cached.tile = tile;
            return None;
        }
        let vertices = res.dynamic_vertices(heights);
        self.0 = Some(CachedGroundHeights { of, tile, vertices: vertices.clone() });
        Some(vertices)
    }
}

/// The attribute `name` of each vertex, which reads its height from
/// `heights`, an `f32` a vertex.
#[must_use]
pub fn height_binding(heights: &VertexBuffer, name: &'static str) -> VertexBinding {
    let attribute = VertexAttribute { name, format: AttributeDataType::Float, offset: 0 };
    VertexBinding::new(heights, size_of::<f32>() as u32, vec![attribute])
}

/// A tile's draw whose points stand on the ground: its mesh, and the
/// heights of the ground under its vertices, which an attribute of theirs
/// reads.
pub struct StandingDraw {
    pub mesh: Mesh,
    heights: GroundHeights,
}

impl StandingDraw {
    /// The draw of `mesh`, which stands on no ground yet.
    #[must_use]
    pub fn new(mesh: Mesh) -> Self {
        StandingDraw { mesh, heights: GroundHeights::default() }
    }

    /// Over `ground`, has the attribute `name` of the draw's vertices read the
    /// heights of the ground under `centers`, the center of each vertex's
    /// point in `tile`: those of the ground they were of while it stays the
    /// frame's, else written again, through `res`.
    pub fn stand(
        &mut self,
        res: &mut Resources<'_>,
        ground: Option<&FrameGround>,
        tile: UnwrappedTileID,
        name: &'static str,
        centers: &[[i16; 2]],
    ) {
        let Some(ground) = ground.filter(|ground| !self.heights.is_valid_for(ground, tile)) else {
            return;
        };
        let bounds = point_bounds(centers.iter().copied());
        let tile_ground = ground.tile(tile);
        let heights: Vec<f32> =
            centers.iter().map(|&[x, y]| tile_ground.height(glam::Vec2::new(f32::from(x), f32::from(y)))).collect();
        if let Some(vertices) = self.heights.write_for(res, ground, tile, bounds, &heights)
            && let Some(attrs) = self.mesh.vertex_attributes_mut(res.context)
        {
            height_binding(&vertices, name).bind(attrs);
        }
    }
}

/// The texture of the ground's depth, of the frame's size, the depth
/// attachment it draws with, and the pass that draws it. The pass draws
/// into neither of the frame's attachments, which a window's framebuffer
/// can't share with other textures.
#[derive(Default)]
pub(crate) struct GroundDepth {
    texture: Option<(Texture, Size)>,
    /// The depth the pass tests, made with it, of the texture's size.
    depth: Option<GpuTexture>,
}

impl GroundDepth {
    /// The texture of a frame of `size` device pixels, rendered at half
    /// resolution per axis (4× fewer pixels and 4× less attachment VRAM; all
    /// shaders map NDC using the texture's actual dimensions).
    pub(crate) fn texture(&mut self, context: &mut Context, size: Size) -> Texture {
        let size = Size::new(size.width.div_ceil(2).max(1), size.height.div_ceil(2).max(1));
        match &self.texture {
            Some((texture, made)) if *made == size => texture.clone(),
            _ => {
                let texture = context.add_texture_with(|texture| {
                    texture.set_size(size);
                    texture.set_format(DEPTH_FORMAT);
                    texture.set_render_target();
                    texture.set_sampler(SamplerState {
                        filter: TextureFilterType::Nearest,
                        wrap_u: TextureWrapType::Clamp,
                        wrap_v: TextureWrapType::Clamp,
                        ..SamplerState::default()
                    });
                });
                self.depth = None;
                self.texture.insert((texture, size)).0.clone()
            }
        }
    }

    /// The pass that draws the ground into the texture, cleared to no
    /// ground, testing a depth attachment of its own, cleared too. `None`
    /// without a texture, or where making it through `gpu` failed, which
    /// fails the frame.
    pub(crate) fn pass(&mut self, gpu: &mut dyn Gpu, context: &mut Context) -> Option<OpenPass> {
        let (texture, size) = self.texture.as_ref()?;
        let made = context.create_texture(gpu, texture).and_then(|color| {
            if self.depth.is_none() {
                self.depth = Some(context.device().attachment(gpu, "ground depth", *size, DEPTH_STENCIL)?);
            }
            Ok(color)
        });
        let color = match made {
            Ok(color) => color,
            Err(error) => {
                context.fail(format!("Making the ground's depth failed: {error}"));
                return None;
            }
        };
        Some(OpenPass {
            label: "ground depth",
            color: Some(ColorAttachment { texture: color, load: LoadOp::Clear(Rgba::new(0.0, 0.0, 0.0, 0.0)) }),
            // The depth test's alone: the texture holds the ground's depth
            // that later passes read.
            depth_stencil: self
                .depth
                .as_ref()
                .map(|depth| DepthStencilAttachment::cleared(depth.id(), StoreOp::Discard)),
            size: *size,
            targets: TargetFormats { color: Some(DEPTH_FORMAT), depth_stencil: Some(DEPTH_STENCIL) },
        })
    }

    /// Drops the texture and its depth, in a frame that doesn't draw the
    /// ground's depth.
    pub(crate) fn clear(&mut self) {
        self.texture = None;
        self.depth = None;
    }
}
