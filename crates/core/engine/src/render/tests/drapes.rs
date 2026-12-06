//! The terrain's drapes: the stencil a drape clears, the frame's tiles a
//! drape draws, the drapes that hold a texture, and the meshes they share.

use std::collections::BTreeSet;
use std::sync::Arc;

use glam::DVec4;
use mln_gfx::gpu::Scissor;
use mln_style::bitmap::PremultipliedImage;
use mln_style::constants::EXTENT;
use mln_style::geo::LatLng;
use mln_style::size::Size;
use mln_style::tile_id::CanonicalTileID;

use super::{TestRenderer, style_of, update_parameters};
use crate::camera::transform::Transform;
use crate::camera::{CameraOptions, ConstrainMode, Elevation};
use crate::exec::pool::Pool;
use crate::layer::render_layer::FrameSourceTiles;
use crate::map::MapMode;
use crate::render::clip_masks::ClipMasks;
use crate::render::frame::Frame;
use crate::render::layer_composite::LayerComposite;
use crate::render::paint_parameters::{PaintParameters, TransformParameters};
use crate::render::terrain::Drapes;
use crate::render::tile::{FoundTile, RenderTile};
use crate::render::update_parameters::UpdateParameters;
use crate::storage::{FileSource, Resource, Responder, Response};
use crate::tile::{OverscaledTileID, UnwrappedTileID};
use crate::{RenderMode, RendererEvent};

fn tile(wrap: i16, z: u8, x: u32, y: u32) -> UnwrappedTileID {
    UnwrappedTileID::with_wrap(wrap, CanonicalTileID::new(z, x, y))
}

/// Where a pass clears the stencil only as it begins, a drape clears it by
/// drawing the mask of a tile that covers its whole target, also in another
/// world copy than the first: its own tile.
#[test]
fn a_drape_clears_its_stencil_over_its_whole_target() {
    crate::tests::with_context(|_, context| {
        let mut transform = Transform::new(ConstrainMode::HeightOnly);
        transform.resize(Size::new(512, 512)).unwrap();
        transform.jump_to(&CameraOptions {
            center: Some(LatLng::new(30.0, 20.0).unwrap()),
            zoom: Some(3.7),
            ..Default::default()
        });
        let view = transform.view();
        let frame = Frame::new(view, false, None);
        let (mut clip_masks, mut layer_composite) = (ClipMasks::default(), LayerComposite::default());
        let size = mln_gfx::Size::new(512, 512);
        let scissor = Scissor::whole(size);
        let mut parameters = PaintParameters::new(
            context,
            &mut clip_masks,
            &mut layer_composite,
            &frame,
            crate::render::paint_parameters::PaintTarget {
                pixel_ratio: 1.0,
                renderable_size: size,
                scissor_rect: scissor,
                composites_with_frame_depth: false,
            },
        );
        assert_eq!(parameters.context.caps().stencil_clear, mln_gfx::gpu::StencilClearMethod::Draw);
        let drape = tile(1, 3, 5, 2);
        let transform = TransformParameters::for_drape(view, 1.0, &drape);
        let (mut drape_masks, mut drape_composite) = (ClipMasks::default(), LayerComposite::default());
        let drape_parameters =
            parameters.drape(&transform, &mut drape_masks, &mut drape_composite, mln_gfx::Size::new(1024, 1024), drape);
        let [clear] = drape_parameters.stencil_clear_tiles(&[drape])[..] else {
            panic!("one tile that clears the stencil");
        };
        let extent = f64::from(EXTENT);
        let clip = |x, y| transform.proj_matrix * transform.view.tile_matrix(&clear) * DVec4::new(x, y, 0.0, 1.0);
        let (north_west, south_east) = (clip(0.0, 0.0), clip(extent, extent));
        let covers = |corner: DVec4, x: f64, y: f64| corner.x * x >= 1.0 - 1e-9 && corner.y * y >= 1.0 - 1e-9;
        assert!(covers(north_west, -1.0, 1.0), "{clear:?}: {north_west}");
        assert!(covers(south_east, 1.0, -1.0), "{clear:?}: {south_east}");
    });
}

/// A drape draws the frame's tiles that overlap its tile, its own, its
/// ancestors and its descendants: on Mercator those of its world copy, and
/// on the globe, which has no world copies, those of every copy. Near the
/// antimeridian, a zoom 0 drape in copy 0 draws the western zoom 1 tile
/// that the globe's cover puts in copy 1, as its west half.
#[test]
fn a_drape_draws_the_tiles_that_overlap_its_tile() {
    let mercator = [
        tile(0, 3, 5, 2),  // the drape's tile
        tile(0, 2, 2, 1),  // its parent
        tile(0, 0, 0, 0),  // the world's
        tile(0, 5, 21, 9), // a descendant
        tile(0, 3, 4, 2),  // a neighbor
        tile(0, 4, 8, 4),  // the neighbor's child
        tile(0, 2, 3, 1),  // a cousin
        tile(1, 3, 5, 2),  // the drape's tile in the next world copy
    ];
    let antimeridian = [tile(1, 1, 0, 0), tile(0, 1, 1, 0), tile(1, 2, 0, 1)];
    let cases: [(&[UnwrappedTileID], UnwrappedTileID, bool, &[UnwrappedTileID]); 3] = [
        (&mercator, mercator[0], false, &mercator[..4]),
        (&antimeridian, tile(0, 0, 0, 0), true, &antimeridian),
        (&antimeridian, tile(0, 0, 0, 0), false, &antimeridian[1..2]),
    ];
    for (ids, drape, globe, expected) in cases {
        let render_tiles: Vec<RenderTile> =
            ids.iter().map(|id| RenderTile::of_tile_id(*id, id.overscale_to(id.canonical.z), false)).collect();
        let contents = vec![None; render_tiles.len()];
        let found: Vec<FoundTile> = (0..render_tiles.len()).map(|tile| FoundTile { tile, view: None }).collect();
        let source = FrameSourceTiles::new(&render_tiles, &contents, &found);
        let drawn: Vec<UnwrappedTileID> = source
            .overlapping::<crate::tests::types::layers::TestRaster>(0..found.len(), "raster", drape, globe)
            .iter()
            .map(|tile| tile.tile.id)
            .collect();
        assert_eq!(expected, &drawn[..], "drape {drape:?}, globe {globe}");
    }
}

/// Answers every request at once with a PNG of sea level in the Mapbox
/// encoding, (1 · 65536 + 134 · 256 + 160) · 0.1 − 10000 = 0 m, which a
/// raster source draws as an opaque color.
struct SeaLevel;

impl FileSource for SeaLevel {
    fn load(&self, _resource: &Resource, responder: Responder) {
        let mut image = PremultipliedImage::new(Size::new(256, 256));
        for texel in image.data.as_chunks_mut::<4>().0 {
            *texel = [1, 134, 160, 255];
        }
        let mut response = Response::new();
        response.data = Some(Arc::new(crate::image::encode_png(&image)));
        responder.send(response);
    }

    fn can_request(&self, _resource: &Resource) -> bool {
        true
    }
}

/// A continuous map of `style` at zoom 2 over 10° E, 10° S, seen from above
/// over a 256 px target, drawn until a frame of the camera on the terrain's
/// ground is complete. Returns what `read` reads of its drapes then.
fn drapes_of<R>(style: &str, read: impl FnOnce(&Drapes) -> R) -> R {
    let style = Arc::new(style_of(style));
    let size = Size::new(256, 256);
    // The renderer's background work runs between its frames.
    let pool = Pool::local();
    let mut renderer = TestRenderer::new(size, &pool);
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(size).unwrap();
    transform.jump_to(&CameraOptions {
        center: Some(LatLng::new(-10.0, 10.0).unwrap()),
        zoom: Some(2.0),
        ..Default::default()
    });
    let file_source: Arc<dyn FileSource> = Arc::new(SeaLevel);
    let mut elevation: Option<Arc<dyn Elevation>> = None;
    loop {
        let parameters = UpdateParameters {
            file_source: Some(Arc::clone(&file_source)),
            elevation: elevation.clone(),
            ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
        };
        let mut complete = false;
        for event in renderer.frame(&Arc::new(parameters)) {
            match event {
                RendererEvent::RenderFrameFinished { mode, .. } => complete = mode == RenderMode::Full,
                RendererEvent::TerrainElevation(ground) => elevation = ground,
                _ => {}
            }
        }
        if complete {
            return read(renderer.renderer.terrain().drapes());
        }
        pool.run_all();
    }
}

/// A stack has a drape with a texture only in the terrain tiles where its
/// layers draw something, so a stack holds no memory where it draws
/// nothing: here each raster's stack, only in the tile of its source's
/// bounds, of a style whose circle splits two raster layers into two
/// stacks.
#[test]
fn a_stack_has_a_drape_texture_only_where_its_layers_draw() {
    let two_stacks = r#"{
        "version": 8,
        "terrain": {"source": "dem"},
        "sources": {
            "dem": {"type": "raster-dem", "tiles": ["dem/{z}/{x}/{y}.png"], "tileSize": 256, "maxzoom": 10},
            "north-west": {"type": "raster", "tiles": ["a/{z}/{x}/{y}.png"], "bounds": [-20, 10, -10, 20]},
            "south-east": {"type": "raster", "tiles": ["b/{z}/{x}/{y}.png"], "bounds": [20, -30, 30, -20]},
            "point": {"type": "geojson", "data": {"type": "Point", "coordinates": [10, -10]}}
        },
        "layers": [
            {"id": "north-west", "type": "raster", "source": "north-west", "paint": {"raster-fade-duration": 0}},
            {"id": "circle", "type": "circle", "source": "point"},
            {"id": "south-east", "type": "raster", "source": "south-east", "paint": {"raster-fade-duration": 0}}
        ]
    }"#;
    let tile = |x, y| OverscaledTileID::new(2, 0, CanonicalTileID::new(2, x, y));
    let expected = BTreeSet::from([(tile(1, 1), 0), (tile(2, 2), 1)]);
    let textured: BTreeSet<_> = drapes_of(two_stacks, |drapes| drapes.textured().into_iter().collect());
    assert_eq!(expected, textured);
}

/// The drapes that a tile overlaps draw its one value: each draws the same
/// mesh of a raster source's one tile, which covers the world.
#[test]
fn the_drapes_a_tile_overlaps_draw_its_one_value() {
    let one_tile_under_every_drape = r#"{
        "version": 8,
        "terrain": {"source": "dem"},
        "sources": {
            "dem": {"type": "raster-dem", "tiles": ["dem/{z}/{x}/{y}.png"], "tileSize": 256, "maxzoom": 10},
            "world": {"type": "raster", "tiles": ["a/{z}/{x}/{y}.png"], "maxzoom": 0}
        },
        "layers": [{"id": "world", "type": "raster", "source": "world", "paint": {"raster-fade-duration": 0}}]
    }"#;
    let meshes = drapes_of(one_tile_under_every_drape, |drapes| drapes.meshes(0));
    assert!(meshes.len() > 1, "the tile under more than one drape: {meshes:?}");
    let first = meshes[0].1.clone();
    assert_eq!(1, first.len(), "one draw of the tile in each drape: {meshes:?}");
    for (tile, drawn) in &meshes {
        assert_eq!(&first, drawn, "the drape of {tile:?} draws another mesh");
    }
}
