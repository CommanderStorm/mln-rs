//! Runtime-defined engine source types and dynamic data origins.
//!
//! Static source types implement [`SourceType`](crate::source::SourceType) and
//! [`DataOrigin`](crate::source::DataOrigin) at compile time. A
//! [`DynamicSourceType`] implements `ErasedSourceType` directly from a
//! [`DynamicStyleSourceType`] and a [`DynamicSourceHandler`], adapting
//! [`DynamicOrigin`] instances into `ErasedOrigin`.

use std::any::Any;
use std::marker::PhantomData;
use std::sync::Arc;

use mln_style::Source;
use mln_style::bitmap::PremultipliedImage;
use mln_style::crs::WorldMapping;
use mln_style::error::Error;
use mln_style::layer::SourceKind;
use mln_style::source::dynamic::DynamicStyleSourceType;
use mln_style::source::{ErasedDescription, ErasedStyleSourceType};
use mln_style::tileset::{RasterEncoding, Tileset};

use crate::exec::pool::Pool;
use crate::query::FeatureExtensionValue;
use crate::source::erased::{DescribeImageJob, DescribeJob, ErasedOrigin, ErasedSourceType, UpdateParts};
use crate::source::{
    Cover, Described, Load, MapSettings, OfflineResources, Replier, Respond, SourceSummary, Supplied, TileNecessity,
    TileOperation, TileTimes,
};
use crate::storage::Data;
use crate::storage::resource::RequestOrder;
use crate::tile::{OverscaledTileID, TileData};
use crate::tile_store::tile_mut::{CopyAnswer, TileMut};

/// A tile payload delivered by a [`DynamicOrigin`].
pub enum DynamicTileItem {
    Geometry(TileData),
    Raster(Data),
    Dem(Data),
}

/// Update context passed to [`DynamicOrigin::update`].
pub struct DynamicOriginUpdate<'a> {
    parts: UpdateParts<'a>,
    kind: SourceKind,
}

impl<'a> DynamicOriginUpdate<'a> {
    #[must_use]
    pub fn source(&self) -> &'a Source {
        self.parts.source
    }

    #[must_use]
    pub fn map(&self) -> &MapSettings {
        self.parts.map
    }

    #[must_use]
    pub fn pool(&self) -> &Pool {
        self.parts.ctx.pool.pool()
    }

    #[must_use]
    pub fn needs_relayout(&self) -> bool {
        self.parts.needs_relayout
    }

    pub fn clear_tiles(&mut self) {
        self.parts.tiles.clear_all(self.parts.ctx);
    }

    pub fn clear_cache(&mut self) {
        self.parts.tiles.reduce_memory_use(self.parts.ctx);
    }

    /// Sets how a `RasterDem` source's pixels encode elevations.
    pub fn set_encoding(&mut self, encoding: RasterEncoding) {
        self.parts.tiles.info.dem_encoding = encoding;
    }

    /// Visits each non-cached cover tile matching `filter`.
    pub fn update_tiles(
        &mut self,
        filter: impl Fn(&OverscaledTileID) -> bool,
        mut f: impl FnMut(&mut dyn Any, &mut DynamicLoadContext<'_, '_>),
    ) {
        let kind = self.kind;
        self.parts.tiles.update_each(
            self.parts.ctx,
            |slot| !slot.place().is_cached() && filter(&slot.tile.id),
            |tile| {
                tile.with_state(|state, tile| {
                    let mut cx = DynamicLoadContext::new(tile, kind);
                    f(state, &mut cx);
                });
            },
        );
    }
}

/// Tile loading context passed to [`DynamicOrigin`] tile hooks.
pub struct DynamicLoadContext<'a, 't> {
    tile: &'a mut TileMut<'t>,
    kind: SourceKind,
}

impl<'a, 't> DynamicLoadContext<'a, 't> {
    fn new(tile: &'a mut TileMut<'t>, kind: SourceKind) -> Self {
        DynamicLoadContext { tile, kind }
    }

    #[must_use]
    pub fn id(&self) -> &OverscaledTileID {
        &self.tile.tile().id
    }

    #[must_use]
    pub fn necessity(&self) -> TileNecessity {
        self.tile.tile().load.necessity
    }

    #[must_use]
    pub fn order(&self) -> RequestOrder {
        self.tile.tile().load.order.clone()
    }

    #[must_use]
    pub fn is_renderable(&self) -> bool {
        self.tile.tile().is_renderable()
    }

    pub fn set_times(&mut self, times: TileTimes) {
        self.tile.tile_mut().load.times = times;
    }

    /// Starts an asynchronous load, returning a thread-safe [`Replier`] whose
    /// replies arrive in [`DynamicOrigin::receive`].
    pub fn begin_load(&mut self) -> Replier<Box<dyn Any + Send>> {
        let load = self.tile.next();
        let tile = self.tile.tile_mut();
        tile.load.current = Some(load);
        tile.load.failed = false;
        let tile = self.tile.key();
        Replier { inbox: self.tile.store().inbox.clone(), tile, load, reply: PhantomData }
    }

    /// Delivers a tile payload matching the origin's [`SourceKind`], or `None`
    /// for an empty tile. A kind mismatch fails the tile cleanly.
    pub fn deliver(&mut self, item: Option<DynamicTileItem>) {
        self.tile.tile_mut().load.failed = false;
        match (self.kind, item) {
            (SourceKind::Geometry, Some(DynamicTileItem::Geometry(data))) => self.tile.take_data(Some(data), false),
            (SourceKind::Geometry, None) => self.tile.take_data(None, false),
            (SourceKind::Raster, Some(DynamicTileItem::Raster(data)))
            | (SourceKind::RasterDem, Some(DynamicTileItem::Dem(data))) => self.tile.take_image(Some(data), false),
            (SourceKind::Raster | SourceKind::RasterDem, None) => self.tile.take_image(None, false),
            _ => {
                self.tile.fail(Error::failed("dynamic source delivered a tile item of the wrong source kind"));
            }
        }
    }

    pub fn missing(&mut self) {
        self.tile.tile_mut().load.failed = false;
        self.tile.take_missing();
    }

    pub fn fail(&mut self, error: Error) {
        self.tile.fail(error);
    }

    pub fn fail_retrying(&mut self, error: Error) {
        self.tile.tile_mut().load.failed = true;
        self.tile.fail(error);
    }

    pub fn keep_data(&mut self) {
        self.tile.tile_mut().load.failed = false;
        self.tile.keep_data();
    }

    pub fn tried_optional(&mut self) {
        self.tile.tile_mut().load.tried_optional = true;
    }

    /// Reports a load operation (`RequestedFromCache`, `RequestedFromNetwork`,
    /// `LoadFromCache`, or `LoadFromNetwork`). Other operations are ignored.
    pub fn report(&mut self, op: TileOperation) {
        if matches!(
            op,
            TileOperation::RequestedFromCache
                | TileOperation::RequestedFromNetwork
                | TileOperation::LoadFromCache
                | TileOperation::LoadFromNetwork
        ) {
            self.tile.action(op);
        }
    }

    pub fn changed(&mut self) {
        self.tile.store_mut().changed();
    }

    /// Drops a geometry tile's data and style so it lays out anew.
    pub fn reset(&mut self) {
        if self.kind == SourceKind::Geometry {
            self.tile.reset();
        }
    }
}

/// Another world copy of the same tile, handed to [`DynamicOrigin::start`].
pub struct DynamicWorldCopy<'a> {
    state: &'a dyn Any,
    answer: Option<CopyAnswer>,
}

impl<'a> DynamicWorldCopy<'a> {
    #[must_use]
    pub fn state(&self) -> &'a dyn Any {
        self.state
    }

    pub fn take_into(self, cx: &mut DynamicLoadContext<'_, '_>) -> bool {
        let Some(answer) = self.answer else {
            return false;
        };
        cx.tile.take_copy(answer);
        true
    }
}

/// Render-thread tile origin for a [`DynamicSourceType`].
pub trait DynamicOrigin: 'static {
    fn kind(&self) -> SourceKind;

    fn update(&mut self, update: &mut DynamicOriginUpdate<'_>) -> Option<Cover>;

    fn start(&mut self, cx: &mut DynamicLoadContext<'_, '_>, copy: Option<DynamicWorldCopy<'_>>) -> Box<dyn Any>;

    fn receive(&mut self, _tile: &mut dyn Any, _reply: Box<dyn Any + Send>, _cx: &mut DynamicLoadContext<'_, '_>) {}

    fn set_necessity(&mut self, _tile: &mut dyn Any, _previous: TileNecessity, _cx: &mut DynamicLoadContext<'_, '_>) {}

    fn retry(&mut self, _tile: &mut dyn Any, _cx: &mut DynamicLoadContext<'_, '_>) {}

    fn failed(&mut self, _tile: &mut dyn Any, _cx: &mut DynamicLoadContext<'_, '_>) {}
}

struct DynamicOriginAdapter(Box<dyn DynamicOrigin>);

impl ErasedOrigin for DynamicOriginAdapter {
    fn kind(&self) -> SourceKind {
        self.0.kind()
    }

    fn update(&mut self, parts: UpdateParts<'_>) -> Option<Cover> {
        let kind = self.0.kind();
        self.0.update(&mut DynamicOriginUpdate { parts, kind })
    }

    fn start(&mut self, copy: Option<(&dyn Any, Option<CopyAnswer>)>, tile: &mut TileMut<'_>) -> Box<dyn Any> {
        let kind = self.0.kind();
        let copy = copy.map(|(state, answer)| DynamicWorldCopy { state, answer });
        self.0.start(&mut DynamicLoadContext::new(tile, kind), copy)
    }

    fn receive(&mut self, state: &mut dyn Any, reply: Box<dyn Any + Send>, tile: &mut TileMut<'_>) {
        let kind = self.0.kind();
        // `Replier<Box<dyn Any + Send>>::send` boxes the reply once more;
        // unwrap that outer box so `DynamicOrigin::receive` gets the exact
        // `Box<dyn Any + Send>` sent by the caller.
        let reply = match reply.downcast::<Box<dyn Any + Send>>() {
            Ok(inner) => *inner,
            Err(other) => other,
        };
        self.0.receive(state, reply, &mut DynamicLoadContext::new(tile, kind));
    }

    fn set_necessity(&mut self, state: &mut dyn Any, previous: TileNecessity, tile: &mut TileMut<'_>) {
        let kind = self.0.kind();
        self.0.set_necessity(state, previous, &mut DynamicLoadContext::new(tile, kind));
    }

    fn retry(&mut self, state: &mut dyn Any, tile: &mut TileMut<'_>) {
        let kind = self.0.kind();
        self.0.retry(state, &mut DynamicLoadContext::new(tile, kind));
    }

    fn failed(&mut self, state: &mut dyn Any, tile: &mut TileMut<'_>) {
        let kind = self.0.kind();
        self.0.failed(state, &mut DynamicLoadContext::new(tile, kind));
    }
}

/// Type-level hooks for a [`DynamicSourceType`].
pub trait DynamicSourceHandler: Send + Sync + 'static {
    fn supply(&self, source: &Source) -> Box<dyn DynamicOrigin>;

    fn attribution(&self, _source: &Source) -> Option<String> {
        None
    }

    fn summary(&self, _source: &Source) -> SourceSummary {
        SourceSummary::default()
    }

    fn load(&self, _source: &Source) -> Load<ErasedDescription> {
        Load::Done
    }

    fn describes_in_background(&self) -> bool {
        false
    }

    fn describes_in_world(&self) -> bool {
        false
    }

    fn describe(
        &self,
        _source: &Source,
        _world: &WorldMapping,
        _data: Option<Data>,
        respond: Respond<Described<ErasedDescription>>,
    ) {
        respond(Err(Error::failed("this dynamic source fetches nothing")));
    }

    fn describe_image(&self, _source: &Source, _image: PremultipliedImage) -> Described<ErasedDescription> {
        Err(Error::failed("this dynamic source fetches no image"))
    }

    fn metadata_changed(&self, _previous: &Source, _source: &Source) -> bool {
        false
    }
}

/// Why creating a [`DynamicSourceType`] failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DynamicSourceTypeError {
    #[error("dynamic source type '{0}' must feed layers of one source kind")]
    InvalidSourceKind(String),
}

/// A validated, process-lifetime dynamic engine source type.
pub struct DynamicSourceType {
    style: &'static DynamicStyleSourceType,
    handler: Arc<dyn DynamicSourceHandler>,
}

impl std::fmt::Debug for DynamicSourceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DynamicSourceType").field("style", &self.style).finish_non_exhaustive()
    }
}

impl DynamicSourceType {
    /// Validates `style` (requiring a `layer_kind` of a source) and leaks
    /// a process-lifetime [`DynamicSourceType`].
    pub fn leak(
        style: &'static DynamicStyleSourceType,
        handler: Arc<dyn DynamicSourceHandler>,
    ) -> Result<&'static Self, DynamicSourceTypeError> {
        if matches!(style.info().layer_kind, SourceKind::None | SourceKind::Any) {
            return Err(DynamicSourceTypeError::InvalidSourceKind(style.info().name.to_owned()));
        }
        Ok(Box::leak(Box::new(DynamicSourceType { style, handler })))
    }

    #[must_use]
    pub fn style_type(&self) -> &'static DynamicStyleSourceType {
        self.style
    }
}

impl ErasedSourceType for DynamicSourceType {
    fn style(&self) -> &'static dyn ErasedStyleSourceType {
        self.style
    }

    fn supply(&self, source: &Source) -> Supplied {
        Supplied::Tiles(Box::new(DynamicOriginAdapter(self.handler.supply(source))))
    }

    fn plan_load(&self, source: &Source) -> Load<ErasedDescription> {
        self.handler.load(source)
    }

    fn describes_in_background(&self) -> bool {
        self.handler.describes_in_background()
    }

    fn describes_in_world(&self) -> bool {
        self.handler.describes_in_world()
    }

    fn describe_job(&self, source: &Source, world: &WorldMapping, data: Option<Data>) -> DescribeJob {
        let handler = Arc::clone(&self.handler);
        let source = source.clone();
        let world = world.clone();
        Box::new(move |respond| {
            handler.describe(&source, &world, data, respond);
        })
    }

    fn describe_image_job(&self, source: &Source) -> DescribeImageJob {
        let handler = Arc::clone(&self.handler);
        let source = source.clone();
        Box::new(move |image| handler.describe_image(&source, image))
    }

    fn metadata_changed(&self, previous: &Source, source: &Source) -> bool {
        self.handler.metadata_changed(previous, source)
    }

    fn attribution(&self, source: &Source) -> Option<String> {
        self.handler.attribution(source)
    }

    fn summary(&self, source: &Source) -> SourceSummary {
        self.handler.summary(source)
    }

    fn offline(&self, _source: &Source) -> OfflineResources {
        OfflineResources::None
    }

    fn offline_tileset(&self, _source: &Source, _tilejson: &[u8]) -> Result<Tileset, String> {
        Err(format!("a {} source has no TileJSON", self.style.info().name))
    }

    fn query_feature_extension(
        &self,
        _source: &Source,
        _feature: &crate::tile::feature::Feature,
        _extension: &str,
        _field: &str,
        _args: Option<&mln_style::feature::PropertyMap>,
    ) -> Result<FeatureExtensionValue, Error> {
        Ok(FeatureExtensionValue::default())
    }
}
