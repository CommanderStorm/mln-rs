use std::sync::Arc;

use glam::Vec2;
use mln_style::error::Error;
use mln_style::{Source, sort};

use crate::draw::context::Context;
use crate::layer::layer_type::ErasedEvaluatedLayer;
use crate::query::FeatureExtensionValue;
use crate::render::tile::{RenderFade, RenderTile, TileContent};
use crate::render::update_parameters::UpdateParameters;
use crate::source::MapSettings;
use crate::source::erased::{ErasedOrigin, ErasedSourceType};
use crate::source::render_source::{RenderSource, RenderSourceBase, RenderTileParameters, TileOrder};
use crate::tile::OverscaledTileID;
use crate::tile_store::source_tiles::{CoverUpdate, SourceTiles};
use crate::tile_store::store::TileStore;
use crate::tile_store::tile_parameters::TileParameters;
use crate::worker::job::SourceKey;

/// The render source of a source with tiles: a view into the tile store,
/// which keeps the tiles and their origin, with the render tiles of the last
/// `update_render_tiles`.
pub(crate) struct RenderTileSource {
    pub(crate) base: RenderSourceBase,
    /// The source's type, which answers the queries of its features'
    /// extensions.
    source_type: &'static dyn ErasedSourceType,
    key: SourceKey,
    fast_pfor_enabled: bool,
    /// The deepest zoom of the last cover's tiles.
    max_zoom: u8,
    /// Whether an update that needed the tiles laid out again came while
    /// the origin had no cover, such as before the source's data: the next
    /// update with a cover lays them out.
    relayout_pending: bool,
    render_tiles: Vec<RenderTile>,
    /// The render tiles in [`TileOrder::ById`], as indexes into them.
    order_by_id: Vec<usize>,
    /// The render tiles in [`TileOrder::ByY`], where the frame's
    /// [`RenderTileParameters::sort_by_y`] asked for them; empty
    /// otherwise.
    order_by_y: Vec<usize>,
}

impl RenderTileSource {
    /// Sorts the render tiles into `order_by_y` in [`TileOrder::ByY`], seen
    /// at `bearing`: the deeper zooms first, then by rotated y and x.
    fn sort_by_y(&mut self, bearing: f32) {
        let tiles = &self.render_tiles;
        let rotation = Vec2::from_angle(bearing);
        let order = &mut self.order_by_y;
        order.extend((0..tiles.len()).filter(|&i| !tiles[i].fade_parent_only));
        sort::sort_indices_by(order, |a, b| {
            let (a, b) = (&tiles[a].id.canonical, &tiles[b].id.canonical);
            let pa = rotation.rotate(Vec2::new(a.x as f32, a.y as f32));
            let pb = rotation.rotate(Vec2::new(b.x as f32, b.y as f32));
            b.z.cmp(&a.z).then(pa.y.total_cmp(&pb.y)).then(pa.x.total_cmp(&pb.x))
        });
    }

    /// The render source of `style_source`, a source of `source_type`,
    /// whose tiles go in `store` and get their data through `origin`.
    pub(crate) fn new(
        style_source: Source,
        source_type: &'static dyn ErasedSourceType,
        origin: Box<dyn ErasedOrigin>,
        store: &mut TileStore,
    ) -> Self {
        let key = store.add_source(style_source.id().to_owned(), origin);
        RenderTileSource {
            base: RenderSourceBase::new(style_source),
            source_type,
            key,
            fast_pfor_enabled: false,
            max_zoom: crate::tile::dem::TERRAIN_RGB_MAXZOOM,
            relayout_pending: false,
            render_tiles: Vec::new(),
            order_by_id: Vec::new(),
            order_by_y: Vec::new(),
        }
    }
}

impl RenderTileSource {
    /// The index among the render tiles of `parent`, a tile of `source` that
    /// another fades with, which joins them if no layer draws it.
    fn fade_parent(
        &mut self,
        source: &SourceTiles,
        parent: OverscaledTileID,
        parameters: &RenderTileParameters<'_>,
    ) -> Option<usize> {
        if let Some(index) = self.render_tiles.iter().position(|tile| *tile.overscaled_tile_id() == parent) {
            return Some(index);
        }
        let (slot, tile) = source.tile_at(&parent)?;
        let mut render_tile = RenderTile::new(parent.to_unwrapped(), tile, slot, false);
        render_tile.fade_parent_only = true;
        render_tile.set_projection(parameters.transform);
        self.render_tiles.push(render_tile);
        Some(self.render_tiles.len() - 1)
    }

    /// What the map says of the source's tiles, for its origin.
    fn map_settings(&self, parameters: &TileParameters<'_>) -> MapSettings {
        MapSettings {
            mode: parameters.mode,
            pixel_ratio: parameters.pixel_ratio,
            world: parameters.view.world().clone(),
            max_zoom: parameters.max_zoom,
            file_source: parameters.file_source.clone(),
            fast_pfor_enabled: self.fast_pfor_enabled,
        }
    }
}

impl RenderSource for RenderTileSource {
    fn base(&self) -> &RenderSourceBase {
        &self.base
    }

    fn is_loaded(&self, store: &TileStore) -> bool {
        store.source(self.key).is_none_or(SourceTiles::is_loaded)
    }

    fn update(
        &mut self,
        store: &mut TileStore,
        style_source: Source,
        layers: &[Arc<dyn ErasedEvaluatedLayer>],
        needs_rendering: bool,
        needs_relayout: bool,
        parameters: &TileParameters<'_>,
    ) {
        self.base.style_source = style_source;
        self.base.enabled = needs_rendering;
        let map = self.map_settings(parameters);
        let Some((source, ctx)) = store.source_mut(self.key) else {
            return;
        };
        let needs_relayout = needs_relayout || std::mem::take(&mut self.relayout_pending);
        let Some(cover) = source.update_origin(&self.base.style_source, ctx, &map, needs_relayout) else {
            self.relayout_pending = needs_relayout;
            return;
        };
        self.max_zoom = cover.zoom_range.max;
        let source_id = self.base.style_source.id();
        let terrain_reads = parameters.terrain.filter(|terrain| terrain.source_id == source_id);
        let update = CoverUpdate {
            layers,
            needs_rendering,
            needs_relayout,
            terrain_reads: terrain_reads.map_or(&[], |terrain| &terrain.dem_tiles),
            parameters,
            style_source: &self.base.style_source,
            cover,
        };
        source.update_cover(&update, ctx);
    }

    fn update_render_tiles(&mut self, store: &mut TileStore, parameters: &RenderTileParameters<'_>) {
        self.render_tiles.clear();
        if let Some(source) = store.source(self.key) {
            self.render_tiles.reserve(source.rendered_count());
            let mut fades = Vec::new();
            for rendered in source.rendered() {
                let mut render_tile =
                    RenderTile::new(*rendered.id, rendered.tile, rendered.slot, rendered.hold_for_fade);
                render_tile.set_projection(parameters.transform);
                if let Some(fade) = rendered.fade {
                    fades.push((self.render_tiles.len(), fade));
                }
                self.render_tiles.push(render_tile);
            }
            for (index, fade) in fades {
                let parent = fade.parent.and_then(|parent| self.fade_parent(source, parent, parameters));
                self.render_tiles[index].fade =
                    Some(RenderFade { parent, elapsed: fade.elapsed, fade_in: fade.fade_in });
            }
        }
        let tiles = &self.render_tiles;
        self.order_by_id.clear();
        self.order_by_id.extend((0..tiles.len()).filter(|&i| !tiles[i].hold_for_fade() && !tiles[i].fade_parent_only));
        self.order_by_y.clear();
        if parameters.sort_by_y {
            self.sort_by_y(parameters.transform.view.angle() as f32);
        }
    }

    fn release_render_data(&mut self) {
        self.render_tiles = Vec::new();
        self.order_by_id = Vec::new();
        self.order_by_y = Vec::new();
    }

    fn upload(&mut self, store: &mut TileStore, context: &mut Context) {
        store.upload(self.key, &self.render_tiles, context);
    }

    fn tiles(&self) -> Option<SourceKey> {
        Some(self.key)
    }

    fn render_tiles(&self) -> &[RenderTile] {
        &self.render_tiles
    }

    fn tile_order(&self, order: TileOrder) -> Option<&[usize]> {
        Some(match order {
            TileOrder::ById => &self.order_by_id,
            TileOrder::ByY => &self.order_by_y,
        })
    }

    fn tile_contents<'a>(&'a self, store: &'a TileStore, contents: &mut Vec<Option<TileContent<'a>>>) {
        let tiles = store.source(self.key);
        let content_of = |tile: &RenderTile| tiles?.contents_at(tile.overscaled_tile_id(), tile.slot());
        contents.extend(self.render_tiles.iter().map(|tile| content_of(tile).map(TileContent::Tile)));
    }

    fn query_feature_extensions(
        &self,
        feature: &crate::tile::feature::Feature,
        extension: &str,
        extension_field: &str,
        args: Option<&mln_style::feature::PropertyMap>,
    ) -> Result<FeatureExtensionValue, Error> {
        self.source_type.query_feature_extension(&self.base.style_source, feature, extension, extension_field, args)
    }

    fn update_origin(&mut self, store: &mut TileStore, style_source: &Source, parameters: &UpdateParameters) {
        let map = MapSettings {
            mode: parameters.mode,
            pixel_ratio: parameters.pixel_ratio,
            world: parameters.view.world().clone(),
            max_zoom: parameters.max_zoom,
            file_source: parameters.file_source.clone(),
            fast_pfor_enabled: self.fast_pfor_enabled,
        };
        if let Some((source, ctx)) = store.source_mut(self.key) {
            source.update_origin(style_source, ctx, &map, false);
        }
    }

    fn set_fast_pfor_enabled(&mut self, enable: bool) {
        self.fast_pfor_enabled = enable;
    }

    fn dump_debug_logs(&self) {}

    fn max_zoom(&self) -> Option<u8> {
        Some(self.max_zoom)
    }
}
