// A source's tiles as a map's frames update them: which tiles it requests
// and when, what their answers become, how long it keeps them, and how
// GeoJSON and image sources follow their data.

mod fast_camera;
mod geojson;
mod globe;
mod image;
mod requests;
mod responses;
mod retention;
mod tile_options;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mln_style::geo::LatLng;
use mln_style::layer::{Layer, LayerStyle};
use mln_style::layers::{Circle, Hillshade, Line, Raster};
use mln_style::size::Size;
use mln_style::sources::{raster_dem_source, raster_source, vector_source};
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;
use mln_style::tileset::PartialTileset;
use mln_style::types::ProjectionDefinition;
use mln_style::{Edit, Source, Style};
use parking_lot::Mutex;

use crate::camera::transform::Transform;
use crate::camera::{CameraOptions, ConstrainMode, TransformState};
use crate::exec::pool::TaskGroup;
use crate::exec::queue::Queue;
use crate::layer::layer_type::{ErasedEvaluatedLayer, EvaluatedLayer};
use crate::map::MapMode;
use crate::source::render_source::RenderSource;
use crate::storage::stub_file_source::{ResponseType, StubFileSource};
use crate::storage::{FileSource, Kind, RequestOrder, Resource, Responder, Response};
use crate::tile::OverscaledTileID;
use crate::tile_store::TileLodMode;
use crate::tile_store::source_tiles::SourceTiles;
use crate::tile_store::store::TileStore;
use crate::tile_store::tile_parameters::TileParameters;

/// A map's camera, 512 pixels square at zoom 0 over lng/lat 0, 0 until a
/// test moves it, and the loop and pool that its sources' tiles load and lay
/// out on.
struct SourceTest {
    run_loop: Queue<()>,
    transform: Transform,
    thread_pool: TaskGroup,
}

/// The tile parameters of a frame of `state` on a map of `mode`, whose
/// tiles load through `file_source` and prefetch no coarser zoom.
fn tile_parameters(
    state: &TransformState,
    mode: MapMode,
    file_source: Option<Arc<dyn FileSource>>,
) -> TileParameters<'_> {
    TileParameters {
        pixel_ratio: 1.0,
        view: state.view(),
        min_zoom: state.min_zoom(),
        max_zoom: state.limits().max_zoom,
        file_source,
        mode,
        time: None,
        prefetch_zoom_delta: 0,
        tile_lod_min_radius: 3.0,
        tile_lod_scale: 1.0,
        tile_lod_pitch_threshold: (60.0 / 180.0) * std::f64::consts::PI,
        tile_lod_zoom_shift: 0.0,
        tile_lod_mode: TileLodMode::Default,
        subdivision_granularity: SubdivisionGranularitySetting::none(),
        global_state: None,
        font_faces: None,
        glyph_pbfs: true,
        placement_commits: 0,
        terrain: None,
    }
}

impl SourceTest {
    fn new() -> Self {
        let mut transform = Transform::new(ConstrainMode::HeightOnly);
        transform.resize(Size::new(512, 512)).unwrap();
        transform.jump_to(&CameraOptions { center: Some(LatLng::default()), zoom: Some(0.0), ..Default::default() });
        SourceTest { run_loop: Queue::new(), transform, thread_pool: TaskGroup::new(&crate::tests::pool()) }
    }

    /// Moves the camera to `zoom` over `center`, north up.
    fn look_at(&mut self, center: LatLng, zoom: f64) {
        self.transform.jump_to(&CameraOptions { center: Some(center), zoom: Some(zoom), ..Default::default() });
    }

    /// The tile parameters of a frame of the camera, whose tiles load
    /// through `file_source`.
    fn parameters(&self, mode: MapMode, file_source: Option<Arc<dyn FileSource>>) -> TileParameters<'_> {
        tile_parameters(self.transform.state(), mode, file_source)
    }

    /// A tile store whose jobs run on the thread pool, and whose replies wake
    /// the test's loop.
    fn store(&self) -> TileStore {
        crate::tests::pool_store_waking(&self.thread_pool, &self.run_loop)
    }

    /// Waits for a task for the test's loop or a reply for `store`, a store
    /// of [`store`](Self::store), then runs the loop's tasks and `store`'s
    /// update, as the renderer's.
    fn turn(&self, store: &mut TileStore) {
        self.run_loop.park();
        self.run_loop.run_once(&mut ());
        crate::tests::update(store);
    }

    /// Turns until `done` holds after a turn.
    fn turn_until(&self, store: &mut TileStore, mut done: impl FnMut(&mut TileStore) -> bool) {
        loop {
            self.turn(store);
            if done(store) {
                return;
            }
        }
    }
}

impl Drop for SourceTest {
    fn drop(&mut self) {
        self.thread_pool.wait();
    }
}

/// `source` after `edit`, made through a style that holds it.
fn edited(source: &Source, edit: Edit) -> Source {
    let mut style = Style::new(Arc::clone(crate::tests::registry().style()));
    style.apply(Edit::AddSource(source.clone())).unwrap();
    style.apply(edit).unwrap();
    style.source(source.id()).unwrap().clone()
}

/// The tiled source types.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tiled {
    Raster,
    RasterDem,
    Vector,
}

impl Tiled {
    /// A raster, hillshade or line (source-layer "water") layer "id" on
    /// "source", as evaluated values.
    fn layers(self) -> Vec<Arc<dyn ErasedEvaluatedLayer>> {
        let properties: Arc<dyn ErasedEvaluatedLayer> = match self {
            Tiled::Raster => {
                let layer = Layer::new(crate::tests::registry().style(), "raster", "id", "source").unwrap();
                let mut layer = EvaluatedLayer::<Raster>::registered(LayerStyle::recover(layer.style()).unwrap());
                // The style's default, which the layer's evaluation gives.
                layer.paint.raster_fade_duration = mln_style::property::evaluated::Evaluated::Constant(300.0);
                Arc::new(layer)
            }
            Tiled::RasterDem => {
                let layer = Layer::new(crate::tests::registry().style(), "hillshade", "id", "source").unwrap();
                Arc::new(EvaluatedLayer::<Hillshade>::registered(LayerStyle::recover(layer.style()).unwrap()))
            }
            Tiled::Vector => {
                let mut layer = Layer::new(crate::tests::registry().style(), "line", "id", "source").unwrap();
                layer.set_source_layer("water");
                Arc::new(EvaluatedLayer::<Line>::registered(LayerStyle::recover(layer.style()).unwrap()))
            }
        };
        vec![properties]
    }

    /// The source "source" of `tileset`, described as the style lists it:
    /// raster or raster-dem with tile size 512, or vector.
    fn source(self, tileset: PartialTileset) -> Source {
        let source = match self {
            Tiled::Raster => raster_source("source", None, tileset, 512),
            Tiled::RasterDem => raster_dem_source("source", None, tileset, 512),
            Tiled::Vector => vector_source("source", None, tileset),
        };
        crate::tests::ready(source)
    }
}

/// A tileset of every zoom, whose tiles' URLs are "tiles".
fn tiles_tileset() -> PartialTileset {
    PartialTileset { tiles: Some(vec!["tiles".to_owned()]), ..Default::default() }
}

/// A circle layer "id" on "source", as evaluated values.
fn circle_layers() -> Vec<Arc<dyn ErasedEvaluatedLayer>> {
    let layer = Layer::new(crate::tests::registry().style(), "circle", "id", "source").unwrap();
    vec![Arc::new(EvaluatedLayer::<Circle>::registered(LayerStyle::recover(layer.style()).unwrap()))]
}

/// A file source whose tile requests never answer, as tiles in flight: it
/// records each request's tile and order, and each cancellation.
#[derive(Default)]
struct PendingTileSource {
    requested: Arc<Mutex<Vec<(i8, i32, i32)>>>,
    orders: Arc<Mutex<Vec<RequestOrder>>>,
    cancelled: Arc<Mutex<Vec<(i8, i32, i32)>>>,
}

impl FileSource for PendingTileSource {
    fn load(&self, resource: &Resource, responder: Responder) {
        let data = resource.tile_data.as_ref().expect("only tiles are requested");
        let tile = (data.z, data.x, data.y);
        self.requested.lock().push(tile);
        self.orders.lock().push(resource.order.clone());
        let cancelled = Arc::clone(&self.cancelled);
        responder.on_cancel(move || cancelled.lock().push(tile));
        // The request stays open until it's cancelled.
        std::mem::forget(responder);
    }

    fn can_request(&self, _resource: &Resource) -> bool {
        true
    }
}

/// A tiled source of tiles up to zoom 14, drawn with the camera of a map,
/// whose tile requests are answered, empty, only when the test says so.
struct Frames {
    test: SourceTest,
    file_source: Arc<StubFileSource>,
    requests: Arc<AtomicUsize>,
    source: Source,
    store: TileStore,
    render_source: Box<dyn RenderSource>,
    layers: Vec<Arc<dyn ErasedEvaluatedLayer>>,
    prefetch_zoom_delta: u8,
    latitude: f64,
    /// The placements committed before the next update.
    placement_commits: u64,
    /// The time of the next update.
    time: Option<mln_style::time::Instant>,
}

impl Frames {
    /// A vector source from `min_zoom` in `projection`, seen in a viewport of
    /// `size`.
    fn new(projection: &str, size: Size, min_zoom: u8) -> Self {
        Self::of(Tiled::Vector, projection, size, min_zoom)
    }

    /// A source of `kind`, as [`new`](Self::new) makes.
    fn of(kind: Tiled, projection: &str, size: Size, min_zoom: u8) -> Self {
        let mut test = SourceTest::new();
        test.transform.resize(size).unwrap();
        test.transform.set_projection(ProjectionDefinition::from_name(projection).into());
        let file_source = Arc::new(StubFileSource::new(ResponseType::Manual));
        let requests = Arc::new(AtomicUsize::new(0));
        {
            let requests = Arc::clone(&requests);
            file_source.set_response(Kind::Tile, move |_| {
                requests.fetch_add(1, Ordering::SeqCst);
                let mut response = Response::new();
                response.no_content = true;
                Some(response)
            });
        }
        let source = kind.source(PartialTileset { min_zoom: Some(min_zoom), max_zoom: Some(14), ..tiles_tileset() });
        let mut store =
            crate::tests::tile_store(&test.thread_pool, Box::new(crate::worker::tile_workers::InlineWorkers));
        let render_source = crate::tests::create_render_source(&source, &mut store);
        Frames {
            test,
            file_source,
            requests,
            source,
            store,
            render_source,
            layers: kind.layers(),
            prefetch_zoom_delta: 0,
            latitude: 0.0,
            placement_commits: 0,
            time: None,
        }
    }

    /// Answers every tile request with `response`.
    fn answer_with(&self, response: Response) {
        self.file_source.set_response(Kind::Tile, move |_| Some(response.clone()));
    }

    fn set_max_overscale_factor(&mut self, factor: Option<u8>) {
        let mut common = *self.source.common();
        common.max_overscale_factor = factor;
        self.source = self.source.with_common(common);
    }

    fn pyramid(&self) -> &SourceTiles {
        self.render_source.tiles().and_then(|key| self.store.source(key)).expect("the source's tiles")
    }

    /// Moves the camera and updates the source, as a frame would.
    fn update(&mut self, longitude: f64, zoom: f64) {
        self.test.look_at(LatLng::new(self.latitude, longitude).unwrap(), zoom);
        self.update_rendering(true);
    }

    /// Updates the source at this camera, as a frame does in which its
    /// layers are visible, or (with `false`) hidden.
    fn update_rendering(&mut self, needs_rendering: bool) {
        let file_source: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&self.file_source);
        let mut parameters = self.test.parameters(MapMode::Continuous, Some(file_source));
        parameters.prefetch_zoom_delta = self.prefetch_zoom_delta;
        parameters.placement_commits = self.placement_commits;
        parameters.time = self.time;
        let (store, source, layers) = (&mut self.store, self.source.clone(), &self.layers);
        self.render_source.update(store, source, layers, needs_rendering, false, &parameters);
    }

    /// Updates the source at this camera until every tile it asks for has
    /// loaded.
    fn load(&mut self, longitude: f64, zoom: f64) {
        self.update(longitude, zoom);
        for _ in 0..100 {
            self.file_source.respond_to_all();
            while self.test.run_loop.run_once(&mut ()) {}
            self.test.thread_pool.wait();
            while self.test.run_loop.run_once(&mut ()) {}
            crate::tests::update(&mut self.store);
            self.update(longitude, zoom);
            if self.pyramid().is_loaded() {
                return;
            }
        }
        panic!("the tiles did not load");
    }

    /// The canonical ids of the pyramid's tiles of zoom `z`.
    fn tiles_at(&self, z: u8) -> Vec<CanonicalTileID> {
        self.pyramid().cover().map(|tile| tile.id).filter(|id| id.canonical.z == z).map(|id| id.canonical).collect()
    }

    /// The tiles still loading that no rendered tile stands in for.
    fn bare_tiles(&self) -> Vec<OverscaledTileID> {
        let rendered: Vec<CanonicalTileID> = self.pyramid().rendered().map(|rendered| rendered.id.canonical).collect();
        self.pyramid()
            .cover()
            .filter(|tile| {
                !tile.is_renderable()
                    && !rendered
                        .iter()
                        .any(|parent| *parent == tile.id.canonical || tile.id.canonical.is_child_of(parent))
            })
            .map(|tile| tile.id)
            .collect()
    }
}
