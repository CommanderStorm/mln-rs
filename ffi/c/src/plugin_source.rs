//! `plugin_source.h`: unified asynchronous plugin source types, `mln_tile_request`
//! handles (usable from managed and native bindings alike), and map-level
//! source tile invalidation commands.

use core::ffi::c_void;
use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Weak};

use geojson::GeoJson;
use mln_builtins::sources::geojson::{TileFeatures, tile};
use mln_engine::exec::pool::{Pool, TaskGroup};
use mln_engine::map::MapMode;
use mln_engine::source::dynamic::{
    DynamicLoadContext, DynamicOrigin, DynamicOriginUpdate, DynamicSourceHandler, DynamicSourceType, DynamicTileItem,
    DynamicWorldCopy,
};
use mln_engine::source::{Cover, Replier, SourceSummary, TileNecessity, TileTimes};
use mln_engine::storage::Data;
use mln_engine::storage::chrono::Timestamp;
use mln_engine::tile::tile_range::TileRange;
use mln_engine::tile::{MltTile, MvtTile, OverscaledTileID, TileData};
use mln_style::crs::{WorldBox, WorldMapping};
use mln_style::error::{Error as StyleError, ErrorKind};
use mln_style::geo::{LatLng, LatLngBounds};
use mln_style::hash::{HashMap, HashSet};
use mln_style::layer::SourceKind;
use mln_style::range::Range;
use mln_style::source::dynamic::{DynamicSourceData, DynamicSourceParser, DynamicStyleSourceType};
use mln_style::source::{SourceInstance, SourceTypeInfo};
use mln_style::sources::geojson::features_to_world;
use mln_style::tile_id::CanonicalTileID;
use mln_style::tileset::{RasterEncoding, Scheme};
use mln_style::{Source, constants};
use parking_lot::Mutex;

use crate::abi::{Fields, read_sized};
use crate::buffer::{self, LentText};
use crate::callback::{Registration, UserData};
use crate::completion::{self, PendingCompletion};
use crate::error::Error;
use crate::generated::abi::{
    KNOWN_PLUGIN_GEOMETRY_SOURCE_OPTION_FIELDS, KNOWN_PLUGIN_RASTER_DEM_SOURCE_OPTION_FIELDS,
    KNOWN_PLUGIN_SOURCE_TYPE_OPTION_FIELDS, KNOWN_PLUGIN_TILE_TIMES_FIELDS,
};
use crate::generated::types::{
    MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER, MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP,
    MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE, MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP,
    MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING, MLN_PLUGIN_SOURCE_KIND_GEOMETRY, MLN_PLUGIN_SOURCE_KIND_RASTER,
    MLN_PLUGIN_SOURCE_KIND_RASTER_DEM, MLN_PLUGIN_SOURCE_TYPE_OPTION_ATTRIBUTION, MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS,
    MLN_PLUGIN_SOURCE_TYPE_OPTION_FETCHES_OPTIONAL, MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM,
    MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM, MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME,
    MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE, MLN_PLUGIN_TILE_NECESSITY_OPTIONAL, MLN_PLUGIN_TILE_NECESSITY_REQUIRED,
    MLN_PLUGIN_TILE_RESPONSE_EMPTY, MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE, MLN_PLUGIN_TILE_RESPONSE_ERROR,
    MLN_PLUGIN_TILE_RESPONSE_GEOJSON, MLN_PLUGIN_TILE_RESPONSE_MISSING, MLN_PLUGIN_TILE_RESPONSE_MLT,
    MLN_PLUGIN_TILE_RESPONSE_MVT, MLN_PLUGIN_TILE_SCHEME_TMS, MLN_PLUGIN_TILE_SCHEME_XYZ,
    MLN_PLUGIN_TILE_TIMES_EXPIRES, MLN_PLUGIN_TILE_TIMES_MODIFIED, MLN_STATUS_OK, MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX,
    MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM, mln_buffer_view, mln_canonical_tile_id, mln_completion, mln_diagnostic,
    mln_lat_lng_bounds, mln_map, mln_plugin_source_handler, mln_plugin_source_kind, mln_plugin_source_type_options,
    mln_plugin_tile_cancel_info, mln_plugin_tile_fetch_info, mln_plugin_tile_necessity, mln_plugin_tile_response,
    mln_plugin_tile_times, mln_registry_builder, mln_status, mln_tile_request,
};
use crate::handles::{HandleKind, HandleTable};
use crate::{log_target, map, registry, style};

// ---------------------------------------------------------------------------
// GeoJSON tile cutting options & helper
// ---------------------------------------------------------------------------

/// How GeoJSON delivered to a geometry plugin source is cut into tile
/// coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TileOptions {
    pub(crate) tolerance: f64,
    pub(crate) tile_size: u16,
    pub(crate) buffer: u16,
    pub(crate) clip: bool,
    pub(crate) wrap: bool,
}

impl Default for TileOptions {
    fn default() -> Self {
        Self { tolerance: 0.375, tile_size: constants::TILE_SIZE_I, buffer: 128, clip: false, wrap: false }
    }
}

/// Cuts `geojson` for `tile_id` in the world square of `world`.
pub(crate) fn tile_features(
    geojson: GeoJson,
    tile_id: &CanonicalTileID,
    options: &TileOptions,
    world: &WorldMapping,
) -> TileFeatures {
    if !matches!(&geojson, GeoJson::FeatureCollection(c) if !c.features.is_empty()) {
        return TileFeatures::new();
    }
    let features = match mln_style::feature::geojson::features(geojson) {
        Ok(features) => features,
        Err(e) => {
            tracing::error!(target: log_target::GENERAL, error = %e, "Invalid plugin source GeoJSON tile data");
            return TileFeatures::new();
        }
    };
    let scale = f64::from(constants::EXTENT / i32::from(options.tile_size.max(1)));
    let tile_options = tile::TileOptions {
        extent: constants::EXTENT as u16,
        buffer: (scale * f64::from(options.buffer)).round() as u16,
        tolerance: scale * options.tolerance,
        ..Default::default()
    };
    let wrap = options.wrap && world.wraps();
    let features = features_to_world(features, world);
    tile::cut_tile(&features, tile_id.z, tile_id.x, tile_id.y, &tile_options, wrap, options.clip)
}

/// Parses UTF-8 GeoJSON text (`FeatureCollection`, Feature, or Geometry) into a
/// `FeatureCollection`.
fn parse_tile_geojson(json: &str) -> Result<GeoJson, Error> {
    if json.is_empty() {
        return Err(Error::invalid_argument("GeoJSON data must not be empty"));
    }
    let geojson: GeoJson = serde_json::from_str(json).map_err(|error| {
        let what = if error.is_data() { "invalid" } else { "not valid JSON" };
        Error::invalid_argument(format!("GeoJSON data is {what}: {error}"))
    })?;
    Ok(match geojson {
        GeoJson::FeatureCollection(_) => geojson,
        GeoJson::Feature(feature) => GeoJson::from(vec![feature]),
        GeoJson::Geometry(geometry) => GeoJson::from(vec![geojson::Feature::from(geometry)]),
    })
}

// ---------------------------------------------------------------------------
// Source type configuration & style JSON override parsing
// ---------------------------------------------------------------------------

const DEFAULT_MAX_ZOOM: u8 = 22;

#[derive(Clone, Debug)]
struct SourceTypeConfig {
    layer_kind: SourceKind,
    min_zoom: u8,
    max_zoom: u8,
    tile_size: u16,
    scheme: Scheme,
    bounds: Option<LatLngBounds>,
    attribution: Option<String>,
    dem_encoding: RasterEncoding,
    fetches_optional: bool,
    tile_options: TileOptions,
    explicit_buffer: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct InstanceConfig {
    zoom_range: Range<u8>,
    tile_size: u16,
    scheme: Scheme,
    bounds: Option<LatLngBounds>,
    attribution: Option<String>,
    dem_encoding: RasterEncoding,
    fetches_optional: bool,
    tile_options: Arc<TileOptions>,
}

fn validate_tile_size(tile_size: u32) -> Result<u16, Error> {
    let extent = constants::EXTENT as u32;
    if !tile_size.is_power_of_two() || tile_size > extent {
        return Err(Error::invalid_argument("tile_size must be a power of two within [1, 8192]"));
    }
    Ok(tile_size as u16)
}

fn validate_buffer(buffer: u32, tile_size: u16) -> Result<u16, Error> {
    let extent = constants::EXTENT as u32;
    let max_buffer = u32::from(u16::MAX) / (extent / u32::from(tile_size));
    if buffer > max_buffer {
        return Err(Error::invalid_argument(format!(
            "buffer must be at most {max_buffer} for a tile_size of {tile_size}"
        )));
    }
    Ok(buffer as u16)
}

fn to_plugin_source_kind(kind: mln_plugin_source_kind) -> Result<SourceKind, Error> {
    match kind {
        MLN_PLUGIN_SOURCE_KIND_GEOMETRY => Ok(SourceKind::Geometry),
        MLN_PLUGIN_SOURCE_KIND_RASTER => Ok(SourceKind::Raster),
        MLN_PLUGIN_SOURCE_KIND_RASTER_DEM => Ok(SourceKind::RasterDem),
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_source_kind {other}"))),
    }
}

/// Parses standard style-JSON overrides (`minzoom`, `maxzoom`, `tileSize`,
/// `scheme`, `bounds`, `attribution`, `encoding`, `buffer`, `tolerance`,
/// `clip`, `wrap`) on top of `defaults`.
fn resolve_instance_config(defaults: &SourceTypeConfig, options_json: &str) -> Result<InstanceConfig, String> {
    let value: serde_json::Value =
        serde_json::from_str(options_json).map_err(|e| format!("source options are not valid JSON: {e}"))?;
    let Some(obj) = value.as_object() else {
        return Err("source options must be a JSON object".to_owned());
    };

    let mut min_zoom = defaults.min_zoom;
    let mut max_zoom = defaults.max_zoom;
    let mut tile_size = defaults.tile_size;
    let mut scheme = defaults.scheme;
    let mut bounds = defaults.bounds;
    let mut attribution = defaults.attribution.clone();
    let mut dem_encoding = defaults.dem_encoding;
    let mut tile_options = defaults.tile_options.clone();
    let mut buffer_u32 = u32::from(defaults.tile_options.buffer);
    let mut explicit_buffer = defaults.explicit_buffer;

    if let Some(v) = obj.get("minzoom") {
        let n = v.as_f64().ok_or_else(|| "minzoom must be a number".to_owned())?;
        min_zoom = style::whole_zoom(n, 32, "min_zoom").map_err(|e| e.message().to_owned())?;
    }
    if let Some(v) = obj.get("maxzoom") {
        let n = v.as_f64().ok_or_else(|| "maxzoom must be a number".to_owned())?;
        max_zoom = style::whole_zoom(n, 32, "max_zoom").map_err(|e| e.message().to_owned())?;
    }
    if min_zoom > max_zoom {
        return Err("min_zoom must be less than or equal to max_zoom".to_owned());
    }

    if let Some(v) = obj.get("tileSize") {
        let n = v.as_f64().ok_or_else(|| "tileSize must be a number".to_owned())?;
        if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > f64::from(u32::MAX) {
            return Err("tile_size must be a power of two within [1, 8192]".to_owned());
        }
        tile_size = validate_tile_size(n as u32).map_err(|e| e.message().to_owned())?;
        tile_options.tile_size = tile_size;
    }

    if let Some(v) = obj.get("scheme") {
        let s = v.as_str().ok_or_else(|| "scheme must be a string".to_owned())?;
        scheme = match s {
            "xyz" => Scheme::Xyz,
            "tms" => Scheme::Tms,
            other => return Err(format!("unknown tile scheme \"{other}\"; expected \"xyz\" or \"tms\"")),
        };
    }

    if let Some(v) = obj.get("bounds") {
        let arr = v.as_array().ok_or_else(|| "bounds must be an array of 4 numbers".to_owned())?;
        if arr.len() != 4 {
            return Err("bounds must be an array of 4 numbers [west, south, east, north]".to_owned());
        }
        let mut coords = [0.0f64; 4];
        for (slot, item) in coords.iter_mut().zip(arr) {
            let n = item.as_f64().ok_or_else(|| "bounds entries must be finite numbers".to_owned())?;
            if !n.is_finite() {
                return Err("bounds entries must be finite numbers".to_owned());
            }
            *slot = n;
        }
        let [west, south, east, north] = coords;
        let sw = LatLng::new(south, west).map_err(|e| format!("invalid bounds southwest: {e}"))?;
        let ne = LatLng::new(north, east).map_err(|e| format!("invalid bounds northeast: {e}"))?;
        if sw.latitude() > ne.latitude() || sw.longitude() > ne.longitude() {
            return Err("bounds southwest must be less than or equal to northeast".to_owned());
        }
        bounds = Some(LatLngBounds::hull(sw, ne));
    }

    if let Some(v) = obj.get("attribution") {
        let s = v.as_str().ok_or_else(|| "attribution must be a string".to_owned())?;
        if s.contains('\0') {
            return Err("attribution must not contain NUL bytes".to_owned());
        }
        attribution = (!s.is_empty()).then(|| s.to_owned());
    }

    if let Some(v) = obj.get("encoding") {
        let s = v.as_str().ok_or_else(|| "encoding must be a string".to_owned())?;
        dem_encoding = match s {
            "mapbox" => RasterEncoding::Mapbox,
            "terrarium" => RasterEncoding::Terrarium,
            other => {
                return Err(format!("unknown raster-dem encoding \"{other}\"; expected \"mapbox\" or \"terrarium\""));
            }
        };
    }

    if let Some(v) = obj.get("buffer") {
        let n = v.as_f64().ok_or_else(|| "buffer must be a non-negative integer".to_owned())?;
        if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > f64::from(u32::MAX) {
            return Err("buffer must be a non-negative integer".to_owned());
        }
        buffer_u32 = n as u32;
        explicit_buffer = true;
    }

    if defaults.layer_kind == SourceKind::Geometry || explicit_buffer {
        tile_options.buffer = validate_buffer(buffer_u32, tile_size).map_err(|e| e.message().to_owned())?;
    }

    if let Some(v) = obj.get("tolerance") {
        let n = v.as_f64().ok_or_else(|| "tolerance must be a number".to_owned())?;
        tile_options.tolerance = style::tolerance(n).map_err(|e| e.message().to_owned())?;
    }

    if let Some(v) = obj.get("clip") {
        tile_options.clip = v.as_bool().ok_or_else(|| "clip must be a boolean".to_owned())?;
    }

    if let Some(v) = obj.get("wrap") {
        tile_options.wrap = v.as_bool().ok_or_else(|| "wrap must be a boolean".to_owned())?;
    }

    Ok(InstanceConfig {
        zoom_range: Range::new(min_zoom, max_zoom),
        tile_size,
        scheme,
        bounds,
        attribution,
        dem_encoding,
        fetches_optional: defaults.fetches_optional,
        tile_options: Arc::new(tile_options),
    })
}

// ---------------------------------------------------------------------------
// Callbacks (zero-leak ownership via Builder -> Registry -> Runtime -> Map/Origin/Request)
// ---------------------------------------------------------------------------

type FetchTileCallback = unsafe extern "C" fn(*mut c_void, *const mln_plugin_tile_fetch_info, mln_tile_request);
type CancelTileCallback = unsafe extern "C" fn(*mut c_void, *const mln_plugin_tile_cancel_info);

struct SourceCallbacks {
    registration: Registration,
    fetch_tile: FetchTileCallback,
    cancel_tile: Option<CancelTileCallback>,
}

fn flip_y_if_tms(tile: CanonicalTileID, scheme: Scheme) -> CanonicalTileID {
    match scheme {
        Scheme::Xyz => tile,
        Scheme::Tms => {
            let max_y = (1u64 << tile.z) - 1;
            CanonicalTileID::new(tile.z, tile.x, (max_y - u64::from(tile.y)) as u32)
        }
    }
}

fn to_c_tile_id(tile: CanonicalTileID, scheme: Scheme) -> mln_canonical_tile_id {
    let tile = flip_y_if_tms(tile, scheme);
    mln_canonical_tile_id { z: u32::from(tile.z), x: tile.x, y: tile.y }
}

fn necessity_to_c(necessity: TileNecessity) -> mln_plugin_tile_necessity {
    match necessity {
        TileNecessity::Required => MLN_PLUGIN_TILE_NECESSITY_REQUIRED,
        TileNecessity::Optional => MLN_PLUGIN_TILE_NECESSITY_OPTIONAL,
    }
}

// ---------------------------------------------------------------------------
// Async tile request handles (`mln_tile_request`)
// ---------------------------------------------------------------------------

struct PendingTileRequest {
    provider: Weak<PluginProvider>,
    tile_id: CanonicalTileID,
    request_id: u64,
    layer_kind: SourceKind,
    tile_options: Arc<TileOptions>,
    world: WorldMapping,
    answered: bool,
}

impl PendingTileRequest {
    fn mark_answered(&mut self) {
        self.answered = true;
    }
}

impl Drop for PendingTileRequest {
    fn drop(&mut self) {
        if !self.answered
            && let Some(provider) = self.provider.upgrade()
        {
            provider.set_tile_error(
                self.tile_id,
                self.request_id,
                StyleError::failed("tile request was released without an answer"),
                false,
            );
        }
    }
}

struct TileRequestObject {
    pending: Mutex<Option<PendingTileRequest>>,
    /// Keeps `SourceCallbacks` alive while any tile request handle is held.
    _callbacks: Arc<SourceCallbacks>,
}

static TILE_REQUESTS: HandleTable<TileRequestObject> = HandleTable::new(HandleKind::TileRequest);

/// Releases `request`, failing its tile load if it was not answered yet.
pub(crate) fn release_request(request: mln_tile_request) -> Result<(), Error> {
    let object = TILE_REQUESTS.remove(request)?;
    let pending = object.pending.lock().take();
    drop(pending);
    Ok(())
}

/// Carries an `mln_tile_request` handle across a delivery queue; if dropped
/// before the queued callback runs (e.g., queue released), releases the handle
/// so the tile fails cleanly.
struct PendingTileHandle(mln_tile_request);

impl PendingTileHandle {
    fn hand_over(self) -> mln_tile_request {
        let handle = self.0;
        core::mem::forget(self);
        handle
    }
}

impl Drop for PendingTileHandle {
    fn drop(&mut self) {
        let _ = release_request(self.0);
    }
}

fn take_pending_request(request: mln_tile_request) -> Result<PendingTileRequest, Error> {
    let object = TILE_REQUESTS.remove(request)?;
    let pending = object.pending.lock().take();
    pending.ok_or_else(|| Error::invalid_state("the tile request was already answered"))
}

/// Reads optional `mln_plugin_tile_times`, validating size and fields mask.
///
/// # Safety
///
/// `times` is null or points to a readable sized `mln_plugin_tile_times`.
fn read_tile_times(times: mln_plugin_tile_times) -> Result<TileTimes, Error> {
    let fields = Fields::new(times.fields, KNOWN_PLUGIN_TILE_TIMES_FIELDS, "mln_plugin_tile_times.fields")?;
    Ok(TileTimes {
        modified: fields
            .get(MLN_PLUGIN_TILE_TIMES_MODIFIED, times.modified_unix_ms)
            .map(|ms| Timestamp::from_secs(ms / 1000)),
        expires: fields
            .get(MLN_PLUGIN_TILE_TIMES_EXPIRES, times.expires_unix_ms)
            .map(|ms| Timestamp::from_secs(ms / 1000)),
        usable_until: None,
    })
}

// ---------------------------------------------------------------------------
// Tile subscription, dedup, caching & invalidation provider
// ---------------------------------------------------------------------------

type SubscriberKey = u64;

#[derive(Clone)]
enum CachedTileAnswer {
    Features(Arc<TileFeatures>, TileTimes),
    Mvt(Option<Data>, TileTimes),
    Mlt(Option<Data>, TileTimes),
    Raster(Data, TileTimes),
    Dem(Data, TileTimes),
    Empty(TileTimes),
    Missing,
}

enum PluginReply {
    Deliver { item: Option<DynamicTileItem>, times: TileTimes },
    Missing,
    Error { error: StyleError, retrying: bool },
    Stale,
}

impl CachedTileAnswer {
    fn to_reply(&self) -> PluginReply {
        match self {
            Self::Features(features, times) => PluginReply::Deliver {
                item: Some(DynamicTileItem::Geometry(TileData::Features(Arc::clone(features)))),
                times: *times,
            },
            Self::Mvt(data, times) => PluginReply::Deliver {
                item: data.as_ref().map(|d| DynamicTileItem::Geometry(TileData::Mvt(MvtTile::new(Arc::clone(d))))),
                times: *times,
            },
            Self::Mlt(data, times) => PluginReply::Deliver {
                item: data.as_ref().map(|d| DynamicTileItem::Geometry(TileData::Mlt(MltTile::new(Arc::clone(d))))),
                times: *times,
            },
            Self::Raster(data, times) => {
                PluginReply::Deliver { item: Some(DynamicTileItem::Raster(Arc::clone(data))), times: *times }
            }
            Self::Dem(data, times) => {
                PluginReply::Deliver { item: Some(DynamicTileItem::Dem(Arc::clone(data))), times: *times }
            }
            Self::Empty(times) => PluginReply::Deliver { item: None, times: *times },
            Self::Missing => PluginReply::Missing,
        }
    }
}

struct Subscriber {
    key: SubscriberKey,
    replier: Replier<Box<dyn Any + Send>>,
    /// Whether this subscriber actively wants the tile loaded.
    active: bool,
    /// The necessity of this subscriber (`Required` wins over `Optional`).
    necessity: TileNecessity,
}

impl Subscriber {
    fn send(&self, reply: PluginReply) {
        self.replier.send(Box::new(reply));
    }
}

#[derive(Default)]
struct TileState {
    subscribers: Vec<Subscriber>,
    /// Active fetch request ID if a fetch is in flight.
    active_request: Option<u64>,
}

impl TileState {
    fn find(&mut self, key: SubscriberKey) -> Option<&mut Subscriber> {
        self.subscribers.iter_mut().find(|s| s.key == key)
    }

    fn wants_fetch(&self) -> bool {
        self.subscribers.iter().any(|s| s.active)
    }

    fn effective_necessity(&self) -> TileNecessity {
        if self.subscribers.iter().any(|s| s.active && s.necessity == TileNecessity::Required) {
            TileNecessity::Required
        } else {
            TileNecessity::Optional
        }
    }
}

enum Region<'a> {
    LngLat(LatLngBounds),
    World { world_box: WorldBox, world: &'a WorldMapping },
}

impl Region<'_> {
    fn tile_range(&self, z: u8) -> TileRange {
        match self {
            Self::LngLat(bounds) => TileRange::from_lat_lng_bounds(bounds, z),
            Self::World { world_box, world } => TileRange::from_world_box_for(world, world_box, z, z),
        }
    }
}

enum HostCall {
    Fetch { tile_id: CanonicalTileID, necessity: TileNecessity, request_id: u64 },
    Cancel(CanonicalTileID),
}

struct TileLoader {
    tile_states: HashMap<CanonicalTileID, TileState>,
    data_cache: HashMap<CanonicalTileID, CachedTileAnswer>,
    next_request_id: u64,
    calls: Vec<HostCall>,
}

impl TileLoader {
    fn new() -> Self {
        Self { tile_states: HashMap::default(), data_cache: HashMap::default(), next_request_id: 1, calls: Vec::new() }
    }

    fn alloc_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        id
    }

    fn fetch_tile(
        &mut self,
        tile_id: &OverscaledTileID,
        key: SubscriberKey,
        replier: Replier<Box<dyn Any + Send>>,
        necessity: TileNecessity,
    ) {
        let canonical = tile_id.canonical;
        let state = self.tile_states.entry(canonical).or_default();
        let index = if let Some(index) = state.subscribers.iter().position(|s| s.key == key) {
            state.subscribers[index].active = true;
            state.subscribers[index].necessity = necessity;
            state.subscribers[index].replier = replier;
            index
        } else {
            state.subscribers.push(Subscriber { key, replier, active: true, necessity });
            state.subscribers.len() - 1
        };
        if let Some(cached) = self.data_cache.get(&canonical) {
            let sub = &state.subscribers[index];
            sub.send(cached.to_reply());
        } else if state.active_request.is_none() {
            let eff = state.effective_necessity();
            let req_id = self.alloc_request_id();
            if let Some(state) = self.tile_states.get_mut(&canonical) {
                state.active_request = Some(req_id);
            }
            self.calls.push(HostCall::Fetch { tile_id: canonical, necessity: eff, request_id: req_id });
        }
    }

    fn cancel_tile(&mut self, tile_id: &OverscaledTileID, key: SubscriberKey) {
        let canonical = tile_id.canonical;
        let Some(state) = self.tile_states.get_mut(&canonical) else {
            return;
        };
        let Some(sub) = state.find(key) else {
            return;
        };
        if !sub.active {
            return;
        }
        sub.active = false;
        self.cancel_if_unneeded(&canonical);
    }

    fn remove_tile(&mut self, tile_id: &OverscaledTileID, key: SubscriberKey) {
        let canonical = tile_id.canonical;
        let Some(state) = self.tile_states.get_mut(&canonical) else {
            return;
        };
        let Some(index) = state.subscribers.iter().position(|s| s.key == key) else {
            return;
        };
        let removed = state.subscribers.remove(index);
        let now_empty = state.subscribers.is_empty();
        if removed.active {
            self.cancel_if_unneeded(&canonical);
        }
        if now_empty {
            self.data_cache.remove(&canonical);
            self.tile_states.remove(&canonical);
        }
    }

    fn is_active_request(&self, tile_id: &CanonicalTileID, request_id: u64) -> bool {
        self.tile_states
            .get(tile_id)
            .is_some_and(|state| state.wants_fetch() && state.active_request == Some(request_id))
    }

    fn deliver_answer(&mut self, tile_id: &CanonicalTileID, request_id: u64, answer: CachedTileAnswer) {
        let Some(state) = self.tile_states.get_mut(tile_id) else {
            return;
        };
        if !state.wants_fetch() || state.active_request != Some(request_id) {
            return;
        }
        state.active_request = None;
        for sub in &state.subscribers {
            sub.send(answer.to_reply());
        }
        self.data_cache.insert(*tile_id, answer);
    }

    fn set_tile_error(&mut self, tile_id: &CanonicalTileID, request_id: u64, error: &StyleError, retrying: bool) {
        let Some(state) = self.tile_states.get_mut(tile_id) else {
            return;
        };
        if !state.wants_fetch() || state.active_request != Some(request_id) {
            return;
        }
        state.active_request = None;
        for sub in &state.subscribers {
            sub.send(PluginReply::Error { error: error.clone(), retrying });
        }
        self.data_cache.remove(tile_id);
    }

    fn invalidate_tile(&mut self, tile_id: &CanonicalTileID) -> bool {
        self.data_cache.remove(tile_id);
        if let Some(state) = self.tile_states.remove(tile_id) {
            self.invalidate(tile_id, &state);
            true
        } else {
            false
        }
    }

    fn invalidate_region(&mut self, region: &Region<'_>) -> bool {
        let mut tile_ranges: HashMap<u8, TileRange> = HashMap::default();
        let intersecting: Vec<CanonicalTileID> = self
            .tile_states
            .keys()
            .filter(|tile_id| {
                tile_ranges.entry(tile_id.z).or_insert_with(|| region.tile_range(tile_id.z)).contains(tile_id)
            })
            .copied()
            .collect();
        self.data_cache.retain(|tile_id, _| {
            !tile_ranges.entry(tile_id.z).or_insert_with(|| region.tile_range(tile_id.z)).contains(tile_id)
        });
        let invalidated = !intersecting.is_empty();
        for tile_id in intersecting {
            self.invalidate_tile(&tile_id);
        }
        invalidated
    }

    fn invalidate_all(&mut self) {
        let all: Vec<CanonicalTileID> = self.tile_states.keys().copied().collect();
        for tile_id in all {
            self.invalidate_tile(&tile_id);
        }
        self.data_cache.clear();
    }

    fn invalidate(&mut self, tile_id: &CanonicalTileID, state: &TileState) {
        for sub in &state.subscribers {
            sub.send(PluginReply::Stale);
        }
        if state.wants_fetch() {
            self.calls.push(HostCall::Cancel(*tile_id));
        }
        self.data_cache.remove(tile_id);
    }

    fn cancel_if_unneeded(&mut self, tile_id: &CanonicalTileID) {
        let Some(state) = self.tile_states.get_mut(tile_id) else {
            return;
        };
        if !state.wants_fetch() {
            state.active_request = None;
            self.calls.push(HostCall::Cancel(*tile_id));
        }
    }
}

struct PluginProvider {
    callbacks: Arc<SourceCallbacks>,
    source_id: Arc<LentText>,
    options_json: Arc<LentText>,
    projection_name: Arc<LentText>,
    layer_kind: SourceKind,
    scheme: Scheme,
    tile_options: Arc<TileOptions>,
    world: WorldMapping,
    loader: Mutex<TileLoader>,
    calls: TaskGroup,
    this: Weak<Self>,
}

impl PluginProvider {
    fn new(
        callbacks: Arc<SourceCallbacks>,
        source_id: &str,
        options_json: &str,
        layer_kind: SourceKind,
        config: &InstanceConfig,
        world: WorldMapping,
        pool: &Pool,
    ) -> Arc<Self> {
        let projection_name = Arc::new(LentText::new(world.name()));
        Arc::new_cyclic(|this| Self {
            callbacks,
            source_id: Arc::new(LentText::new(source_id)),
            options_json: Arc::new(LentText::new(options_json)),
            projection_name,
            layer_kind,
            scheme: config.scheme,
            tile_options: Arc::clone(&config.tile_options),
            world,
            loader: Mutex::new(TileLoader::new()),
            calls: TaskGroup::serial(pool),
            this: Weak::clone(this),
        })
    }

    fn fetch_tile(
        &self,
        tile_id: OverscaledTileID,
        key: SubscriberKey,
        replier: Replier<Box<dyn Any + Send>>,
        necessity: TileNecessity,
    ) {
        self.with_loader(move |loader| loader.fetch_tile(&tile_id, key, replier, necessity));
    }

    fn cancel_tile(&self, tile_id: OverscaledTileID, key: SubscriberKey) {
        self.with_loader(move |loader| loader.cancel_tile(&tile_id, key));
    }

    fn remove_tile(&self, tile_id: OverscaledTileID, key: SubscriberKey) {
        self.with_loader(move |loader| loader.remove_tile(&tile_id, key));
    }

    fn deliver_answer(&self, tile_id: CanonicalTileID, request_id: u64, answer: CachedTileAnswer) {
        self.with_loader(move |loader| loader.deliver_answer(&tile_id, request_id, answer));
    }

    fn deliver_answer_with(
        &self,
        tile_id: CanonicalTileID,
        request_id: u64,
        make: impl FnOnce() -> CachedTileAnswer + Send + 'static,
    ) {
        self.call(move |provider| {
            if provider.loader.lock().is_active_request(&tile_id, request_id) {
                let answer = make();
                provider.locked(|loader| loader.deliver_answer(&tile_id, request_id, answer));
            }
        });
    }

    fn set_tile_error(&self, tile_id: CanonicalTileID, request_id: u64, error: StyleError, retrying: bool) {
        self.with_loader(move |loader| loader.set_tile_error(&tile_id, request_id, &error, retrying));
    }

    fn invalidate_tile(self: &Arc<Self>, external_tile: CanonicalTileID) -> bool {
        let canonical = flip_y_if_tms(external_tile, self.scheme);
        self.locked_async_calls(|loader| loader.invalidate_tile(&canonical))
    }

    fn invalidate_region(self: &Arc<Self>, bounds: LatLngBounds) -> bool {
        let region = if self.world.is_mercator() {
            Region::LngLat(bounds)
        } else {
            Region::World { world_box: self.world.lng_lat_box_to_world_box(&bounds), world: &self.world }
        };
        self.locked_async_calls(|loader| loader.invalidate_region(&region))
    }

    /// Invalidates every active tile synchronously and delivers any queued
    /// cancellations asynchronously, keeping `self` alive until the task
    /// finishes even if the origin has already dropped its provider reference
    /// on `clear_tiles()`.
    fn invalidate_all(self: &Arc<Self>) {
        self.locked_async_calls(TileLoader::invalidate_all);
    }

    fn with_loader(&self, change: impl FnOnce(&mut TileLoader) + Send + 'static) {
        self.call(move |provider| provider.locked(change));
    }

    /// Mutates the loader synchronously under the lock so tile-store replies
    /// (`PluginReply::Stale`) are queued before the map command returns, while
    /// dispatching any host callbacks asynchronously on `self.calls`.
    fn locked_async_calls<R>(self: &Arc<Self>, change: impl FnOnce(&mut TileLoader) -> R) -> R {
        let (result, calls) = {
            let mut loader = self.loader.lock();
            let result = change(&mut loader);
            (result, core::mem::take(&mut loader.calls))
        };
        if !calls.is_empty() {
            let provider = Arc::clone(self);
            self.calls.spawn(move || provider.dispatch_calls(calls));
        }
        result
    }

    fn locked(&self, change: impl FnOnce(&mut TileLoader)) {
        let calls = {
            let mut loader = self.loader.lock();
            change(&mut loader);
            core::mem::take(&mut loader.calls)
        };
        self.dispatch_calls(calls);
    }

    fn dispatch_calls(&self, calls: Vec<HostCall>) {
        for call in calls {
            match call {
                HostCall::Fetch { tile_id, necessity, request_id } => {
                    self.dispatch_fetch(tile_id, necessity, request_id);
                }
                HostCall::Cancel(tile_id) => {
                    self.dispatch_cancel(tile_id);
                }
            }
        }
    }

    fn dispatch_fetch(&self, tile_id: CanonicalTileID, necessity: TileNecessity, request_id: u64) {
        let pending = PendingTileRequest {
            provider: Weak::clone(&self.this),
            tile_id,
            request_id,
            layer_kind: self.layer_kind,
            tile_options: Arc::clone(&self.tile_options),
            world: self.world.clone(),
            answered: false,
        };
        let obj =
            Arc::new(TileRequestObject { pending: Mutex::new(Some(pending)), _callbacks: Arc::clone(&self.callbacks) });
        let Ok(handle) = TILE_REQUESTS.insert(obj) else {
            return;
        };
        let pending_handle = PendingTileHandle(handle);
        let source_id = Arc::clone(&self.source_id);
        let options_json = Arc::clone(&self.options_json);
        let projection_name = Arc::clone(&self.projection_name);
        let tile_bounds = self.world.tile_matrix_set().tile_bounds(tile_id.z, tile_id.x, tile_id.y);
        let c_tile_bounds = crate::generated::types::mln_crs_bounds {
            min: crate::generated::types::mln_crs_point { x: tile_bounds.min.x, y: tile_bounds.min.y },
            max: crate::generated::types::mln_crs_point { x: tile_bounds.max.x, y: tile_bounds.max.y },
        };
        let c_tile_id = to_c_tile_id(tile_id, self.scheme);
        let c_necessity = necessity_to_c(necessity);
        let fetch_fn = self.callbacks.fetch_tile;
        let _ = self.callbacks.registration.deliver(move |user_data: UserData| {
            let handle = pending_handle.hand_over();
            let info = mln_plugin_tile_fetch_info {
                size: size_of::<mln_plugin_tile_fetch_info>() as u32,
                source_id: source_id.view(),
                options_json: options_json.view(),
                tile_id: c_tile_id,
                necessity: c_necessity,
                projection_name: projection_name.view(),
                tile_bounds: c_tile_bounds,
            };
            // SAFETY: `info` and its borrowed views live across the call, and
            // ownership of `handle` transfers to the callback.
            unsafe { fetch_fn(user_data.get(), &raw const info, handle) };
        });
    }

    fn dispatch_cancel(&self, tile_id: CanonicalTileID) {
        let Some(cancel_fn) = self.callbacks.cancel_tile else {
            return;
        };
        let source_id = Arc::clone(&self.source_id);
        let options_json = Arc::clone(&self.options_json);
        let c_tile_id = to_c_tile_id(tile_id, self.scheme);
        let _ = self.callbacks.registration.deliver(move |user_data: UserData| {
            let info = mln_plugin_tile_cancel_info {
                size: size_of::<mln_plugin_tile_cancel_info>() as u32,
                source_id: source_id.view(),
                options_json: options_json.view(),
                tile_id: c_tile_id,
            };
            // SAFETY: `info` and its borrowed views live across the call.
            unsafe { cancel_fn(user_data.get(), &raw const info) };
        });
    }

    fn call(&self, call: impl FnOnce(&Self) + Send + 'static) {
        let this = Weak::clone(&self.this);
        self.calls.spawn(move || {
            if let Some(provider) = this.upgrade() {
                call(&provider);
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Per-SourceInstance controller map for invalidation commands
// ---------------------------------------------------------------------------

struct SourceController {
    provider: Mutex<Option<Weak<PluginProvider>>>,
    invalidate_epoch: AtomicU64,
    clear_epoch: AtomicU64,
}

impl SourceController {
    fn new() -> Self {
        Self { provider: Mutex::new(None), invalidate_epoch: AtomicU64::new(0), clear_epoch: AtomicU64::new(0) }
    }

    fn set_provider(&self, provider: Option<&Arc<PluginProvider>>) {
        *self.provider.lock() = provider.map(Arc::downgrade);
    }

    fn current_provider(&self) -> Option<Arc<PluginProvider>> {
        self.provider.lock().as_ref().and_then(Weak::upgrade)
    }

    fn invalidate_tile(&self, tile: CanonicalTileID) {
        if let Some(provider) = self.current_provider()
            && provider.invalidate_tile(tile)
        {
            self.invalidate_epoch.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn invalidate_region(&self, bounds: LatLngBounds) {
        if let Some(provider) = self.current_provider()
            && provider.invalidate_region(bounds)
        {
            self.invalidate_epoch.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn clear_tiles(&self) {
        self.clear_epoch.fetch_add(1, Ordering::AcqRel);
        if let Some(provider) = self.current_provider() {
            provider.invalidate_all();
        }
    }

    fn invalidate_epoch(&self) -> u64 {
        self.invalidate_epoch.load(Ordering::Acquire)
    }

    fn clear_epoch(&self) -> u64 {
        self.clear_epoch.load(Ordering::Acquire)
    }
}

static CONTROLLERS: LazyLock<Mutex<HashMap<SourceInstance, Vec<Weak<SourceController>>>>> =
    LazyLock::new(Mutex::default);
static REGISTERED_SOURCE_TYPES: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Mutex::default);

fn register_controller(instance: SourceInstance, controller: &Arc<SourceController>) {
    let mut map = CONTROLLERS.lock();
    let list = map.entry(instance).or_default();
    list.retain(|w| w.strong_count() > 0);
    if !list.iter().any(|w| w.ptr_eq(&Arc::downgrade(controller))) {
        list.push(Arc::downgrade(controller));
    }
}

fn unregister_controller(instance: SourceInstance, controller: &Arc<SourceController>) {
    let mut map = CONTROLLERS.lock();
    if let Some(list) = map.get_mut(&instance) {
        let target = Arc::downgrade(controller);
        list.retain(|w| w.strong_count() > 0 && !w.ptr_eq(&target));
        if list.is_empty() {
            map.remove(&instance);
        }
    }
}

fn for_each_controller(instance: SourceInstance, mut f: impl FnMut(&SourceController)) {
    let controllers: Vec<Arc<SourceController>> = {
        let mut map = CONTROLLERS.lock();
        let Some(list) = map.get_mut(&instance) else {
            return;
        };
        let mut live = Vec::with_capacity(list.len());
        list.retain(|w| match w.upgrade() {
            Some(c) => {
                live.push(c);
                true
            }
            None => false,
        });
        if list.is_empty() {
            map.remove(&instance);
        }
        live
    };
    for controller in controllers {
        f(&controller);
    }
}

fn is_plugin_source(source: &Source) -> bool {
    DynamicSourceData::recover(source).is_some() && REGISTERED_SOURCE_TYPES.lock().contains(source.info().name)
}

// ---------------------------------------------------------------------------
// DynamicOrigin implementation
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Subscription {
    Unsubscribed,
    Subscribed { id: OverscaledTileID, key: SubscriberKey, replier: Replier<Box<dyn Any + Send>> },
    Stale { id: OverscaledTileID, key: SubscriberKey },
}

impl Subscription {
    fn key(&self) -> Option<(OverscaledTileID, SubscriberKey)> {
        match self {
            Self::Subscribed { id, key, .. } | Self::Stale { id, key } => Some((*id, *key)),
            Self::Unsubscribed => None,
        }
    }
}

struct PluginTile {
    provider: Option<Arc<PluginProvider>>,
    subscription: Subscription,
}

impl Drop for PluginTile {
    fn drop(&mut self) {
        if let (Some(provider), Some((id, key))) = (&self.provider, self.subscription.key()) {
            provider.remove_tile(id, key);
        }
    }
}

struct PluginOrigin {
    defaults: Arc<SourceTypeConfig>,
    callbacks: Option<Arc<SourceCallbacks>>,
    source: Option<Source>,
    config: Option<InstanceConfig>,
    options_json: Option<String>,
    provider: Option<Arc<PluginProvider>>,
    world: Option<WorldMapping>,
    keys: SubscriberKey,
    controller: Arc<SourceController>,
    registered_instance: Option<SourceInstance>,
    seen_invalidate_epoch: u64,
    seen_clear_epoch: u64,
}

impl Drop for PluginOrigin {
    fn drop(&mut self) {
        self.controller.set_provider(None);
        if let Some(instance) = self.registered_instance.take() {
            unregister_controller(instance, &self.controller);
        }
    }
}

impl PluginOrigin {
    fn new(defaults: Arc<SourceTypeConfig>, callbacks: Option<Arc<SourceCallbacks>>, source: &Source) -> Self {
        let controller = Arc::new(SourceController::new());
        let instance = source.instance();
        register_controller(instance, &controller);
        Self {
            defaults,
            callbacks,
            source: None,
            config: None,
            options_json: None,
            provider: None,
            world: None,
            keys: 0,
            controller,
            registered_instance: Some(instance),
            seen_invalidate_epoch: 0,
            seen_clear_epoch: 0,
        }
    }

    fn subscribe_and_fetch(&mut self, tile: &mut PluginTile, cx: &mut DynamicLoadContext<'_, '_>) {
        let Some(provider) = &tile.provider else {
            return;
        };
        let necessity = cx.necessity();
        match &tile.subscription {
            Subscription::Subscribed { id, key, replier } => {
                provider.fetch_tile(*id, *key, replier.clone(), necessity);
            }
            Subscription::Stale { .. } | Subscription::Unsubscribed => {
                self.keys += 1;
                let (id, key, replier) = (*cx.id(), self.keys, cx.begin_load());
                provider.fetch_tile(id, key, replier.clone(), necessity);
                tile.subscription = Subscription::Subscribed { id, key, replier };
            }
        }
    }
}

impl DynamicOrigin for PluginOrigin {
    fn kind(&self) -> SourceKind {
        self.defaults.layer_kind
    }

    fn update(&mut self, update: &mut DynamicOriginUpdate<'_>) -> Option<Cover> {
        let source = update.source();
        let data = DynamicSourceData::recover(source)?;
        let instance = source.instance();
        if self.registered_instance != Some(instance) {
            if let Some(old) = self.registered_instance.replace(instance) {
                unregister_controller(old, &self.controller);
            }
            register_controller(instance, &self.controller);
        }

        let previous = self.source.replace(source.clone());
        let same = previous.as_ref().is_some_and(|p| Source::ptr_eq(p, source));
        let options_json = data.options_json();
        let new_config = if same && self.config.is_some() {
            self.config.clone()?
        } else {
            match resolve_instance_config(&self.defaults, options_json) {
                Ok(cfg) => cfg,
                Err(msg) => {
                    tracing::error!(
                        target: log_target::GENERAL,
                        source_id = source.id(),
                        error = %msg,
                        "plugin source has invalid options"
                    );
                    return None;
                }
            }
        };
        let differs = self.config.as_ref() != Some(&new_config);
        let options_changed = self.options_json.as_deref() != Some(options_json);
        let world = update.map().world.clone();
        let new_world = self.world.as_ref() != Some(&world);
        let invalidate_epoch = self.controller.invalidate_epoch();
        let invalidated = invalidate_epoch != self.seen_invalidate_epoch;
        if invalidated {
            self.seen_invalidate_epoch = invalidate_epoch;
        }
        let clear_epoch = self.controller.clear_epoch();
        let cleared = clear_epoch != self.seen_clear_epoch;
        if cleared {
            self.seen_clear_epoch = clear_epoch;
        }

        if (!same && (differs || options_changed)) || new_world || cleared {
            update.clear_tiles();
            self.provider = None;
        } else if invalidated && update.map().mode != MapMode::Continuous {
            // Static/tile renders wait for tile completion; drop settled tile
            // entries so a subsequent still-image render waits for the refetch.
            update.clear_tiles();
        }
        if self.provider.is_none()
            && let Some(callbacks) = &self.callbacks
        {
            let provider = PluginProvider::new(
                Arc::clone(callbacks),
                source.id(),
                options_json,
                self.defaults.layer_kind,
                &new_config,
                world.clone(),
                update.pool(),
            );
            self.controller.set_provider(Some(&provider));
            self.provider = Some(provider);
        }
        if self.defaults.layer_kind == SourceKind::RasterDem {
            update.set_encoding(new_config.dem_encoding);
        }
        self.world = Some(world);
        self.config = Some(new_config.clone());
        if options_changed {
            self.options_json = Some(options_json.to_owned());
        }

        let (round_zoom, overscale) = match self.defaults.layer_kind {
            SourceKind::Geometry => (false, true),
            SourceKind::Raster | SourceKind::RasterDem | SourceKind::None | SourceKind::Any => (true, false),
        };
        Some(Cover {
            tile_size: new_config.tile_size,
            zoom_range: new_config.zoom_range,
            bounds: new_config.bounds,
            round_zoom,
            overscale,
            prefetch: true,
            synchronous: false,
        })
    }

    fn start(&mut self, _cx: &mut DynamicLoadContext<'_, '_>, _copy: Option<DynamicWorldCopy<'_>>) -> Box<dyn Any> {
        Box::new(PluginTile { provider: self.provider.clone(), subscription: Subscription::Unsubscribed })
    }

    fn receive(&mut self, tile: &mut dyn Any, reply: Box<dyn Any + Send>, cx: &mut DynamicLoadContext<'_, '_>) {
        let Ok(reply) = reply.downcast::<PluginReply>() else {
            return;
        };
        match *reply {
            PluginReply::Deliver { item, times } => {
                cx.set_times(times);
                cx.deliver(item);
            }
            PluginReply::Missing => cx.missing(),
            PluginReply::Error { error, retrying } => {
                if retrying {
                    cx.fail_retrying(error);
                } else {
                    cx.fail(error);
                }
            }
            PluginReply::Stale => {
                if let Some(tile) = tile.downcast_mut::<PluginTile>()
                    && let Subscription::Subscribed { id, key, .. } = tile.subscription
                {
                    tile.subscription = Subscription::Stale { id, key };
                }
                cx.changed();
            }
        }
    }

    fn set_necessity(&mut self, tile: &mut dyn Any, previous: TileNecessity, cx: &mut DynamicLoadContext<'_, '_>) {
        let Some(tile) = tile.downcast_mut::<PluginTile>() else {
            return;
        };
        let Some(provider) = tile.provider.clone() else {
            return;
        };
        let fetches_optional = self.config.as_ref().is_some_and(|c| c.fetches_optional);
        let unchanged = previous == cx.necessity();
        if unchanged && matches!(tile.subscription, Subscription::Subscribed { .. }) {
            return;
        }
        let should_fetch = fetches_optional || cx.necessity() == TileNecessity::Required;
        if should_fetch {
            self.subscribe_and_fetch(tile, cx);
        } else if !cx.is_renderable()
            && let Subscription::Subscribed { key, .. } | Subscription::Stale { key, .. } = tile.subscription
        {
            provider.cancel_tile(*cx.id(), key);
        }
    }

    fn retry(&mut self, tile: &mut dyn Any, cx: &mut DynamicLoadContext<'_, '_>) {
        let Some(tile) = tile.downcast_mut::<PluginTile>() else {
            return;
        };
        let fetches_optional = self.config.as_ref().is_some_and(|c| c.fetches_optional);
        if fetches_optional || cx.necessity() == TileNecessity::Required {
            self.subscribe_and_fetch(tile, cx);
        }
    }
}

// ---------------------------------------------------------------------------
// DynamicSourceHandler (holds ONLY Weak<SourceCallbacks> — zero leaks!)
// ---------------------------------------------------------------------------

struct PluginSourceHandler {
    defaults: Arc<SourceTypeConfig>,
    callbacks: Weak<SourceCallbacks>,
}

impl DynamicSourceHandler for PluginSourceHandler {
    fn supply(&self, source: &Source) -> Box<dyn DynamicOrigin> {
        Box::new(PluginOrigin::new(Arc::clone(&self.defaults), self.callbacks.upgrade(), source))
    }

    fn attribution(&self, source: &Source) -> Option<String> {
        let json = DynamicSourceData::recover(source).map_or("{}", DynamicSourceData::options_json);
        let cfg = resolve_instance_config(&self.defaults, json).ok()?;
        cfg.attribution
    }

    fn summary(&self, source: &Source) -> SourceSummary {
        let json = DynamicSourceData::recover(source).map_or("{}", DynamicSourceData::options_json);
        let tile_size = resolve_instance_config(&self.defaults, json).ok().map(|cfg| cfg.tile_size);
        SourceSummary { tile_size, ..SourceSummary::default() }
    }
}

// ---------------------------------------------------------------------------
// Registration (`mln_registry_builder_register_source_type`)
// ---------------------------------------------------------------------------

/// # Safety
///
/// `options_ptr` points to a readable sized `mln_plugin_source_type_options`.
unsafe fn validate_options(
    options_ptr: *const mln_plugin_source_type_options,
) -> Result<(String, SourceTypeConfig), Error> {
    // SAFETY: caller's contract.
    let options = unsafe { read_sized(options_ptr) }?;
    let fields =
        Fields::new(options.fields, KNOWN_PLUGIN_SOURCE_TYPE_OPTION_FIELDS, "mln_plugin_source_type_options.fields")?;
    // SAFETY: caller's contract.
    let name = unsafe { buffer::text(options.name, "options.name") }?;
    if name.is_empty() {
        return Err(Error::invalid_argument("options.name must not be empty"));
    }
    let layer_kind = to_plugin_source_kind(options.kind)?;

    let min_zoom = match fields.get(MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM, options.min_zoom) {
        Some(z) => style::whole_zoom(z, 32, "min_zoom")?,
        None => 0,
    };
    let max_zoom = match fields.get(MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM, options.max_zoom) {
        Some(z) => style::whole_zoom(z, 32, "max_zoom")?,
        None => DEFAULT_MAX_ZOOM,
    };
    if min_zoom > max_zoom {
        return Err(Error::invalid_argument("min_zoom must be less than or equal to max_zoom"));
    }

    let defaults = TileOptions::default();
    let tile_size = match fields.get(MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE, options.tile_size) {
        Some(ts) => validate_tile_size(ts)?,
        None => defaults.tile_size,
    };

    let scheme = match fields.get(MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME, options.scheme) {
        None | Some(MLN_PLUGIN_TILE_SCHEME_XYZ) => Scheme::Xyz,
        Some(MLN_PLUGIN_TILE_SCHEME_TMS) => Scheme::Tms,
        Some(other) => return Err(Error::invalid_argument(format!("unknown mln_plugin_tile_scheme {other}"))),
    };

    let bounds = match fields.get(MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS, options.bounds) {
        Some(b) => Some(style::bounds(b)?),
        None => None,
    };

    let attribution = match fields.get(MLN_PLUGIN_SOURCE_TYPE_OPTION_ATTRIBUTION, options.attribution) {
        Some(view) => {
            // SAFETY: caller's contract.
            let text = unsafe { buffer::text(view, "options.attribution") }?;
            (!text.is_empty()).then(|| text.to_owned())
        }
        None => None,
    };

    let fetches_optional =
        fields.get(MLN_PLUGIN_SOURCE_TYPE_OPTION_FETCHES_OPTIONAL, options.fetches_optional).unwrap_or(false);

    let mut dem_encoding = RasterEncoding::Mapbox;
    let mut explicit_buffer = false;
    let mut buffer = defaults.buffer;
    let mut tolerance = defaults.tolerance;
    let mut clip = defaults.clip;
    let mut wrap = defaults.wrap;

    match layer_kind {
        SourceKind::Geometry => {
            // SAFETY: `options.kind` is `MLN_PLUGIN_SOURCE_KIND_GEOMETRY`.
            let geo = unsafe { options.kind_options.geometry };
            let geo_fields = Fields::new(
                geo.fields,
                KNOWN_PLUGIN_GEOMETRY_SOURCE_OPTION_FIELDS,
                "mln_plugin_geometry_source_options.fields",
            )?;
            explicit_buffer = geo_fields.has(MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER);
            let buffer_u32 = geo_fields
                .get(MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER, geo.buffer)
                .unwrap_or(u32::from(defaults.buffer));
            buffer = validate_buffer(buffer_u32, tile_size)?;
            tolerance = match geo_fields.get(MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE, geo.tolerance) {
                Some(t) => style::tolerance(t)?,
                None => defaults.tolerance,
            };
            clip = geo_fields.get(MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP, geo.clip).unwrap_or(defaults.clip);
            wrap = geo_fields.get(MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP, geo.wrap).unwrap_or(defaults.wrap);
        }
        SourceKind::RasterDem => {
            // SAFETY: `options.kind` is `MLN_PLUGIN_SOURCE_KIND_RASTER_DEM`.
            let dem = unsafe { options.kind_options.raster_dem };
            let dem_fields = Fields::new(
                dem.fields,
                KNOWN_PLUGIN_RASTER_DEM_SOURCE_OPTION_FIELDS,
                "mln_plugin_raster_dem_source_options.fields",
            )?;
            dem_encoding = match dem_fields.get(MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING, dem.encoding) {
                None | Some(MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX) => RasterEncoding::Mapbox,
                Some(MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM) => RasterEncoding::Terrarium,
                Some(other) => {
                    return Err(Error::invalid_argument(format!("unknown mln_style_raster_dem_encoding {other}")));
                }
            };
        }
        SourceKind::Raster | SourceKind::None | SourceKind::Any => {}
    }

    Ok((
        name.to_owned(),
        SourceTypeConfig {
            layer_kind,
            min_zoom,
            max_zoom,
            tile_size,
            scheme,
            bounds,
            attribution,
            dem_encoding,
            fetches_optional,
            tile_options: TileOptions { tolerance, tile_size, buffer, clip, wrap },
            explicit_buffer,
        },
    ))
}

/// # Safety
///
/// `handler_ptr` points to a readable sized `mln_plugin_source_handler`.
unsafe fn validate_handler(handler_ptr: *const mln_plugin_source_handler) -> Result<SourceCallbacks, Error> {
    // SAFETY: caller's contract.
    let handler = unsafe { read_sized(handler_ptr) }?;
    let Some(fetch_tile) = handler.fetch_tile else {
        return Err(Error::invalid_argument("plugin source handler requires a fetch_tile callback"));
    };
    let registration =
        Registration::new("plugin source handler", true, handler.user_data, handler.release_user_data, handler.queue)?;
    Ok(SourceCallbacks { registration, fetch_tile, cancel_tile: handler.cancel_tile })
}

fn leak_source_type(
    name: String,
    defaults: Arc<SourceTypeConfig>,
    callbacks: Weak<SourceCallbacks>,
) -> Result<&'static DynamicSourceType, Error> {
    let leaked_name: &'static str = Box::leak(name.into_boxed_str());
    let parser_defaults = Arc::clone(&defaults);
    let parser: DynamicSourceParser =
        Arc::new(move |json: &str| resolve_instance_config(&parser_defaults, json).map(drop));
    let style_type = DynamicStyleSourceType::leak(
        SourceTypeInfo { name: leaked_name, layer_kind: defaults.layer_kind, from_json: true },
        Some(parser),
    )
    .map_err(|e| Error::invalid_argument(e.to_string()))?;
    let handler = Arc::new(PluginSourceHandler { defaults, callbacks });
    let dynamic_type =
        DynamicSourceType::leak(style_type, handler).map_err(|e| Error::invalid_argument(e.to_string()))?;
    REGISTERED_SOURCE_TYPES.lock().insert(leaked_name);
    Ok(dynamic_type)
}

/// `mln_registry_builder_register_source_type()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_register_source_type(
    builder: mln_registry_builder,
    options: *const mln_plugin_source_type_options,
    handler: *const mln_plugin_source_handler,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // Validate completely before acquiring builder or leaking anything.
        // SAFETY: caller's contract.
        let (name, config) = unsafe { validate_options(options) }?;
        // SAFETY: caller's contract.
        let callbacks = Arc::new(unsafe { validate_handler(handler) }?);
        registry::with_builder_and_keep_alive(builder, |inner, keep_alive| {
            if inner.has_source_type(&name) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("source type '{name}' is already registered"),
                ));
            }
            let source_type = leak_source_type(name, Arc::new(config), Arc::downgrade(&callbacks))?;
            inner.add_dynamic_source_type(source_type).map_err(|e| Error::invalid_argument(e.to_string()))?;
            // Accept ownership of `user_data` only once registration has succeeded.
            callbacks.registration.accept();
            keep_alive.push(callbacks);
            Ok(())
        })
    })
}

// ---------------------------------------------------------------------------
// Async tile request answers (`consumes=always`)
// ---------------------------------------------------------------------------

/// `mln_tile_request_deliver()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_tile_request_deliver(
    request: mln_tile_request,
    response: *const mln_plugin_tile_response,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    let status = export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let response = unsafe { read_sized(response) }?;
        match response.kind {
            MLN_PLUGIN_TILE_RESPONSE_GEOJSON => {
                // SAFETY: `response.kind` selects `geojson`.
                let payload = unsafe { response.data.geojson };
                let times = read_tile_times(payload.times)?;
                // SAFETY: caller's contract.
                let json = unsafe { buffer::text(payload.json, "response.data.geojson.json") }?;
                let mut pending = take_pending_request(request)?;
                if pending.layer_kind != SourceKind::Geometry {
                    return Err(Error::invalid_argument("tile request belongs to a non-geometry source"));
                }
                let geojson = parse_tile_geojson(json)?;
                pending.mark_answered();
                if let Some(provider) = pending.provider.upgrade() {
                    let tile_id = pending.tile_id;
                    let request_id = pending.request_id;
                    let tile_options = Arc::clone(&pending.tile_options);
                    let world = pending.world.clone();
                    provider.deliver_answer_with(tile_id, request_id, move || {
                        let features = Arc::new(tile_features(geojson, &tile_id, &tile_options, &world));
                        CachedTileAnswer::Features(features, times)
                    });
                }
                Ok(())
            }
            MLN_PLUGIN_TILE_RESPONSE_MVT => {
                // SAFETY: `response.kind` selects `mvt`.
                let payload = unsafe { response.data.mvt };
                let times = read_tile_times(payload.times)?;
                // SAFETY: caller's contract.
                let slice = unsafe { buffer::bytes(payload.bytes, "response.data.mvt.bytes") }?;
                let mut pending = take_pending_request(request)?;
                if pending.layer_kind != SourceKind::Geometry {
                    return Err(Error::invalid_argument("tile request belongs to a non-geometry source"));
                }
                let data = (!slice.is_empty()).then(|| Arc::new(slice.to_vec()));
                pending.mark_answered();
                if let Some(provider) = pending.provider.upgrade() {
                    provider.deliver_answer(pending.tile_id, pending.request_id, CachedTileAnswer::Mvt(data, times));
                }
                Ok(())
            }
            MLN_PLUGIN_TILE_RESPONSE_MLT => {
                // SAFETY: `response.kind` selects `mlt`.
                let payload = unsafe { response.data.mlt };
                let times = read_tile_times(payload.times)?;
                // SAFETY: caller's contract.
                let slice = unsafe { buffer::bytes(payload.bytes, "response.data.mlt.bytes") }?;
                let mut pending = take_pending_request(request)?;
                if pending.layer_kind != SourceKind::Geometry {
                    return Err(Error::invalid_argument("tile request belongs to a non-geometry source"));
                }
                let data = (!slice.is_empty()).then(|| Arc::new(slice.to_vec()));
                pending.mark_answered();
                if let Some(provider) = pending.provider.upgrade() {
                    provider.deliver_answer(pending.tile_id, pending.request_id, CachedTileAnswer::Mlt(data, times));
                }
                Ok(())
            }
            MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE => {
                // SAFETY: `response.kind` selects `encoded_image`.
                let payload = unsafe { response.data.encoded_image };
                let times = read_tile_times(payload.times)?;
                // SAFETY: caller's contract.
                let slice = unsafe { buffer::bytes(payload.bytes, "response.data.encoded_image.bytes") }?;
                let mut pending = take_pending_request(request)?;
                if slice.is_empty() {
                    return Err(Error::invalid_argument("image bytes must not be empty"));
                }
                let answer = match pending.layer_kind {
                    SourceKind::Raster => CachedTileAnswer::Raster(Arc::new(slice.to_vec()), times),
                    SourceKind::RasterDem => CachedTileAnswer::Dem(Arc::new(slice.to_vec()), times),
                    SourceKind::Geometry | SourceKind::None | SourceKind::Any => {
                        return Err(Error::invalid_argument("tile request belongs to a non-raster source"));
                    }
                };
                pending.mark_answered();
                if let Some(provider) = pending.provider.upgrade() {
                    provider.deliver_answer(pending.tile_id, pending.request_id, answer);
                }
                Ok(())
            }
            MLN_PLUGIN_TILE_RESPONSE_EMPTY => {
                // SAFETY: `response.kind` selects `empty`.
                let times = read_tile_times(unsafe { response.data.empty })?;
                let mut pending = take_pending_request(request)?;
                pending.mark_answered();
                if let Some(provider) = pending.provider.upgrade() {
                    provider.deliver_answer(pending.tile_id, pending.request_id, CachedTileAnswer::Empty(times));
                }
                Ok(())
            }
            MLN_PLUGIN_TILE_RESPONSE_MISSING => {
                let mut pending = take_pending_request(request)?;
                pending.mark_answered();
                if let Some(provider) = pending.provider.upgrade() {
                    provider.deliver_answer(pending.tile_id, pending.request_id, CachedTileAnswer::Missing);
                }
                Ok(())
            }
            MLN_PLUGIN_TILE_RESPONSE_ERROR => {
                // SAFETY: `response.kind` selects `error`.
                let err = unsafe { response.data.error };
                // SAFETY: caller's contract.
                let msg = unsafe { buffer::text(err.message, "response.data.error.message") }?.to_owned();
                let mut pending = take_pending_request(request)?;
                pending.mark_answered();
                if let Some(provider) = pending.provider.upgrade() {
                    provider.set_tile_error(pending.tile_id, pending.request_id, StyleError::failed(msg), err.retrying);
                }
                Ok(())
            }
            other => Err(Error::invalid_argument(format!("unknown mln_plugin_tile_response_kind {other}"))),
        }
    });
    if status != MLN_STATUS_OK {
        let _ = release_request(request);
    }
    status
}

/// `mln_tile_request_release()`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_tile_request_release(request: mln_tile_request) {
    crate::export::catch_and_log(|| {
        let _ = release_request(request);
    });
}

// ---------------------------------------------------------------------------
// Map-level invalidation commands
// ---------------------------------------------------------------------------

/// Runs `act` against the plugin source named `id` in command order on `map`.
///
/// # Safety
///
/// `completion` is null or valid for the header's use of it.
unsafe fn source_command<T: Send + 'static>(
    map_handle: mln_map,
    id: String,
    checked: Result<T, Error>,
    completion: *const mln_completion,
    act: impl FnOnce(SourceInstance, T) + Send + 'static,
) -> Result<(), Error> {
    let value = match checked {
        Ok(value) => value,
        // SAFETY: caller's contract.
        Err(error) => return unsafe { style::fail_in_order(map_handle, completion, error) },
    };
    let object = map::resolve(map_handle)?;
    // SAFETY: caller's contract.
    let pending = unsafe { PendingCompletion::optional(completion) }?;
    let run = move |core: &mut mln_engine::map::Map| -> Result<(), StyleError> {
        let source = core
            .source(&id)
            .ok_or_else(|| StyleError::new(ErrorKind::NotFound, format!("source \"{id}\" does not exist")))?;
        if !is_plugin_source(source) {
            return Err(StyleError::invalid_argument(format!("source \"{id}\" is not a plugin source")));
        }
        act(source.instance(), value);
        Ok(())
    };
    let Some(pending) = pending else {
        let sent = object.map.with_core(run)?;
        sent.on_complete(|result| {
            if let Err(error) = result.and_then(|inner| inner) {
                completion::log_discarded(&error.into());
            }
        });
        return Ok(());
    };
    let sent = object.map.with_core(run)?;
    let handle = object.map.clone();
    completion::forward(sent, Some(pending.accept()), move |result| {
        let result = result.and_then(|inner| inner).map_err(Error::from);
        (result, map::snapshot_generations(&handle))
    });
    Ok(())
}

/// `mln_map_invalidate_source_tile()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_source_tile(
    map: mln_map,
    source_id: mln_buffer_view,
    tile_id: mln_canonical_tile_id,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let id = unsafe { style::required_text(source_id, "source_id") }?;
        // SAFETY: caller's contract.
        unsafe {
            source_command(map, id, style::tile_id(tile_id), completion, |instance, tile| {
                for_each_controller(instance, |c| c.invalidate_tile(tile));
            })
        }
    })
}

/// `mln_map_invalidate_source_region()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_source_region(
    map: mln_map,
    source_id: mln_buffer_view,
    bounds: mln_lat_lng_bounds,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let id = unsafe { style::required_text(source_id, "source_id") }?;
        // SAFETY: caller's contract.
        unsafe {
            source_command(map, id, style::bounds(bounds), completion, |instance, bounds| {
                for_each_controller(instance, |c| c.invalidate_region(bounds));
            })
        }
    })
}

/// `mln_map_clear_source_tiles()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_clear_source_tiles(
    map: mln_map,
    source_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let id = unsafe { style::required_text(source_id, "source_id") }?;
        // SAFETY: caller's contract.
        unsafe {
            source_command(map, id, Ok(()), completion, |instance, ()| {
                for_each_controller(instance, SourceController::clear_tiles);
            })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_from_the_host() -> GeoJson {
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {},
            "geometry": {"type": "Polygon", "coordinates": [[[0, 20], [20, 20], [20, 40], [0, 40], [0, 20]]]}}]}"#
            .parse()
            .unwrap()
    }

    fn box_corners(features: &TileFeatures) -> [(i16, i16); 2] {
        let [feature] = &features[..] else { panic!("one feature: {features:?}") };
        let Some(geo_types::Geometry::Polygon(polygon)) = &feature.geometry else { panic!("a polygon") };
        let ring = &polygon.exterior().0;
        let (xs, ys) = (ring.iter().map(|c| c.x), ring.iter().map(|c| c.y));
        [(xs.clone().min().unwrap(), ys.clone().min().unwrap()), (xs.max().unwrap(), ys.max().unwrap())]
    }

    #[test]
    fn the_hosts_geojson_is_cut_in_the_world_square_of_a_registered_projection() {
        let identity = WorldMapping::new(Arc::new(mln_style::crs::Crs::identity()));
        let root = CanonicalTileID::new(0, 0, 0);

        let tile = tile_features(box_from_the_host(), &root, &TileOptions::default(), &identity);
        assert_eq!([(4096, 2276), (5006, 3186)], box_corners(&tile));

        let tile = tile_features(box_from_the_host(), &root, &TileOptions::default(), &WorldMapping::default());
        assert_eq!([(4096, 3101), (4551, 3631)], box_corners(&tile));
    }

    #[test]
    fn tms_flip_round_trips_and_matches_tms_row() {
        let xyz = CanonicalTileID::new(2, 1, 0);
        let tms = flip_y_if_tms(xyz, Scheme::Tms);
        assert_eq!(tms, CanonicalTileID::new(2, 1, 3));
        assert_eq!(flip_y_if_tms(tms, Scheme::Tms), xyz);
        assert_eq!(flip_y_if_tms(xyz, Scheme::Xyz), xyz);
    }

    #[test]
    fn style_json_overrides_validate_and_override_defaults() {
        let defaults = SourceTypeConfig {
            layer_kind: SourceKind::Geometry,
            min_zoom: 0,
            max_zoom: 22,
            tile_size: 512,
            scheme: Scheme::Xyz,
            bounds: None,
            attribution: Some("Default".to_owned()),
            dem_encoding: RasterEncoding::Mapbox,
            fetches_optional: false,
            tile_options: TileOptions::default(),
            explicit_buffer: false,
        };
        let resolved = resolve_instance_config(
            &defaults,
            r#"{"type":"custom","minzoom":2,"maxzoom":10,"tileSize":256,"scheme":"tms","bounds":[-10,-20,30,40],"attribution":"Override","buffer":64,"tolerance":0.5,"clip":true,"wrap":true,"extra_param":42}"#,
        )
        .unwrap();
        assert_eq!(resolved.zoom_range, Range::new(2, 10));
        assert_eq!(resolved.tile_size, 256);
        assert_eq!(resolved.scheme, Scheme::Tms);
        assert!(resolved.bounds.is_some());
        assert_eq!(resolved.attribution.as_deref(), Some("Override"));
        assert_eq!(resolved.tile_options.buffer, 64);
        assert_eq!(resolved.tile_options.tolerance, 0.5);
        assert!(resolved.tile_options.clip);
        assert!(resolved.tile_options.wrap);

        // Malformed values are rejected with clear errors.
        assert!(resolve_instance_config(&defaults, r#"{"minzoom":10,"maxzoom":4}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"tileSize":300}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"scheme":"bogus"}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"bounds":[1,2,3]}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"bounds":[10,10,-10,-10]}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"encoding":"invalid"}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"tileSize":256,"buffer":70000}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"tolerance":-1}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"clip":"yes"}"#).is_err());
        assert!(resolve_instance_config(&defaults, r#"{"wrap":1}"#).is_err());
    }

    mod integration_tests {
        use std::sync::atomic::AtomicUsize;

        use parking_lot::Condvar;

        use super::super::*;
        use crate::delivery::{mln_delivery_queue_create, mln_delivery_queue_dispatch, mln_delivery_queue_release};
        use crate::generated::types::{
            MLN_FRAME_DEMAND_FORCE, MLN_FRAME_DEMAND_WAIT_FOR_UPDATE, MLN_RENDER_RESULT_RENDERED,
            MLN_STATUS_INVALID_STATE, mln_delivery_queue_options, mln_lat_lng, mln_plugin_tile_bytes,
            mln_plugin_tile_error, mln_plugin_tile_json, mln_plugin_tile_response_data, mln_registry,
            mln_render_session, mln_runtime, mln_runtime_options,
        };
        use crate::handles;
        use crate::map::mln_map_set_style_json;
        use crate::map::tests::{create_map, options as map_options, release_map};
        use crate::registry::{
            mln_registry_builder_build, mln_registry_builder_create, mln_registry_builder_register_builtins,
            mln_registry_builder_release, mln_registry_release,
        };
        use crate::render_session::tests::{
            attach_options, demand, offscreen_target, read_pixel, release_session, wait_for_result,
        };
        use crate::render_target::mln_map_attach;
        use crate::runtime::mln_runtime_create;
        use crate::runtime::tests::{Waiter, release as release_runtime};

        const NO_DIAG: *mut mln_diagnostic = core::ptr::null_mut();

        fn bv(s: &str) -> mln_buffer_view {
            mln_buffer_view { data: s.as_ptr().cast(), size: s.len() }
        }

        fn bytes_view<T>(slice: &[T]) -> mln_buffer_view {
            mln_buffer_view { data: slice.as_ptr().cast(), size: size_of_val(slice) }
        }

        fn zeroed<T>() -> T {
            // SAFETY: all C descriptor structs are plain-old-data.
            unsafe { core::mem::zeroed() }
        }

        unsafe fn deliver_response(request: mln_tile_request, response: mln_plugin_tile_response) -> mln_status {
            // SAFETY: caller upholds handle validity.
            unsafe { mln_tile_request_deliver(request, &raw const response, NO_DIAG) }
        }

        fn tile_response_geojson(json: &str, times: mln_plugin_tile_times) -> mln_plugin_tile_response {
            mln_plugin_tile_response {
                size: size_of::<mln_plugin_tile_response>() as u32,
                kind: MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
                data: mln_plugin_tile_response_data { geojson: mln_plugin_tile_json { json: bv(json), times } },
            }
        }

        fn tile_response_mvt(bytes: &[u8], times: mln_plugin_tile_times) -> mln_plugin_tile_response {
            mln_plugin_tile_response {
                size: size_of::<mln_plugin_tile_response>() as u32,
                kind: MLN_PLUGIN_TILE_RESPONSE_MVT,
                data: mln_plugin_tile_response_data { mvt: mln_plugin_tile_bytes { bytes: bytes_view(bytes), times } },
            }
        }

        fn tile_response_mlt(bytes: &[u8], times: mln_plugin_tile_times) -> mln_plugin_tile_response {
            mln_plugin_tile_response {
                size: size_of::<mln_plugin_tile_response>() as u32,
                kind: MLN_PLUGIN_TILE_RESPONSE_MLT,
                data: mln_plugin_tile_response_data { mlt: mln_plugin_tile_bytes { bytes: bytes_view(bytes), times } },
            }
        }

        fn tile_response_encoded_image(bytes: &[u8], times: mln_plugin_tile_times) -> mln_plugin_tile_response {
            mln_plugin_tile_response {
                size: size_of::<mln_plugin_tile_response>() as u32,
                kind: MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE,
                data: mln_plugin_tile_response_data {
                    encoded_image: mln_plugin_tile_bytes { bytes: bytes_view(bytes), times },
                },
            }
        }

        fn tile_response_empty(times: mln_plugin_tile_times) -> mln_plugin_tile_response {
            mln_plugin_tile_response {
                size: size_of::<mln_plugin_tile_response>() as u32,
                kind: MLN_PLUGIN_TILE_RESPONSE_EMPTY,
                data: mln_plugin_tile_response_data { empty: times },
            }
        }

        fn tile_response_missing() -> mln_plugin_tile_response {
            mln_plugin_tile_response {
                size: size_of::<mln_plugin_tile_response>() as u32,
                kind: MLN_PLUGIN_TILE_RESPONSE_MISSING,
                data: zeroed(),
            }
        }

        fn tile_response_error(message: &str, retrying: bool) -> mln_plugin_tile_response {
            mln_plugin_tile_response {
                size: size_of::<mln_plugin_tile_response>() as u32,
                kind: MLN_PLUGIN_TILE_RESPONSE_ERROR,
                data: mln_plugin_tile_response_data { error: mln_plugin_tile_error { message: bv(message), retrying } },
            }
        }

        fn render_until_pixel(session: mln_render_session, token: &mut u64, size: u32, color: [u8; 4]) {
            while read_pixel(session) != (MLN_STATUS_OK, Some((size, size, color))) {
                *token += 1;
                assert_eq!(demand(session, MLN_FRAME_DEMAND_WAIT_FOR_UPDATE, *token), MLN_STATUS_OK);
                let _ = wait_for_result(session);
            }
        }

        #[derive(Default)]
        struct Releases {
            count: Mutex<usize>,
            changed: Condvar,
        }

        impl Releases {
            fn add(&self) {
                *self.count.lock() += 1;
                self.changed.notify_all();
            }

            fn wait(&self) -> usize {
                let mut count = self.count.lock();
                self.changed.wait_while(&mut count, |count| *count == 0);
                *count
            }
        }

        fn create_runtime_with_registry(registry: mln_registry) -> mln_runtime {
            let opts = mln_runtime_options { size: size_of::<mln_runtime_options>() as u32, registry, ..zeroed() };
            let mut runtime = handles::NULL;
            // SAFETY: local options and out-handle.
            assert_eq!(unsafe { mln_runtime_create(&raw const opts, &raw mut runtime, NO_DIAG) }, MLN_STATUS_OK);
            runtime
        }

        fn attach_offscreen(map: mln_map, width: u32, height: u32) -> mln_render_session {
            let target = offscreen_target(width, height);
            let opts = attach_options();
            let mut session = handles::NULL;
            let attached = Waiter::new();
            // SAFETY: local arguments.
            let status = unsafe {
                mln_map_attach(
                    map,
                    &raw const target,
                    0,
                    &raw const opts,
                    &raw mut session,
                    &raw const attached.descriptor,
                    NO_DIAG,
                )
            };
            assert_eq!((status, attached.status()), (MLN_STATUS_OK, MLN_STATUS_OK));
            session
        }

        const MVT_POINT_TILE: &[u8] = &[
            0x1a, 0x1a, 0x78, 0x02, 0x0a, 0x06, b'p', b'o', b'i', b'n', b't', b's', 0x12, 0x0b, 0x08, 0x01, 0x18, 0x01,
            0x22, 0x05, 0x09, 0x80, 0x20, 0x80, 0x20, 0x28, 0x80, 0x20,
        ];

        struct QueuedSourceState {
            pending: Mutex<Vec<(mln_canonical_tile_id, mln_tile_request)>>,
            cancels: AtomicUsize,
            releases: AtomicUsize,
        }

        unsafe extern "C" fn queued_fetch(
            ud: *mut c_void,
            info: *const mln_plugin_tile_fetch_info,
            request: mln_tile_request,
        ) {
            // SAFETY: `ud` is `&QueuedSourceState`, `info` is valid for this call.
            unsafe {
                let state = &*ud.cast::<QueuedSourceState>();
                state.pending.lock().push(((*info).tile_id, request));
            }
        }

        unsafe extern "C" fn queued_cancel(ud: *mut c_void, _info: *const mln_plugin_tile_cancel_info) {
            // SAFETY: `ud` is `&QueuedSourceState`.
            unsafe {
                (*ud.cast::<QueuedSourceState>()).cancels.fetch_add(1, Ordering::SeqCst);
            }
        }

        unsafe extern "C" fn queued_release(ud: *mut c_void) {
            // SAFETY: `ud` is `&QueuedSourceState`.
            unsafe {
                (*ud.cast::<QueuedSourceState>()).releases.fetch_add(1, Ordering::SeqCst);
            }
        }

        #[test]
        fn plugin_source_delivery_queue_formats_and_invalidation() {
            let state: &'static QueuedSourceState = Box::leak(Box::new(QueuedSourceState {
                pending: Mutex::new(Vec::new()),
                cancels: AtomicUsize::new(0),
                releases: AtomicUsize::new(0),
            }));

            let mut queue = handles::NULL;
            let queue_opts =
                mln_delivery_queue_options { size: size_of::<mln_delivery_queue_options>() as u32, ..zeroed() };
            let (mut builder, mut reg) = (handles::NULL, handles::NULL);
            // SAFETY: local handles and descriptors.
            unsafe {
                assert_eq!(mln_delivery_queue_create(&raw const queue_opts, &raw mut queue, NO_DIAG), MLN_STATUS_OK);
                assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
                assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
                let opts = mln_plugin_source_type_options {
                    size: size_of::<mln_plugin_source_type_options>() as u32,
                    name: bv("test.queued-source"),
                    kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
                    ..zeroed()
                };
                let handler = mln_plugin_source_handler {
                    size: size_of::<mln_plugin_source_handler>() as u32,
                    fetch_tile: Some(queued_fetch),
                    cancel_tile: Some(queued_cancel),
                    user_data: core::ptr::from_ref(state).cast_mut().cast(),
                    release_user_data: Some(queued_release),
                    queue,
                };
                assert_eq!(
                    mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
                    MLN_STATUS_OK
                );
                assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
                mln_registry_builder_release(builder);
            }

            let runtime = create_runtime_with_registry(reg);
            let map = create_map(runtime, &map_options(1.0));
            let style = r#"{
                "version": 8,
                "sources": { "qs": { "type": "test.queued-source" } },
                "layers": [
                    { "id": "bg", "type": "background", "paint": { "background-color": "black" } },
                    { "id": "dots", "type": "circle", "source": "qs", "source-layer": "points", "paint": { "circle-radius": 32, "circle-color": "rgb(0, 255, 0)" } }
                ]
            }"#;
            let styled = Waiter::new();
            // SAFETY: local arguments.
            let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
            assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

            let session = attach_offscreen(map, 32, 32);
            let mut token = 1u64;
            assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
            assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);

            assert!(state.pending.lock().is_empty(), "queued fetch must wait for dispatch");
            while state.pending.lock().is_empty() {
                // SAFETY: live queue handle.
                assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
                if state.pending.lock().is_empty() {
                    std::thread::yield_now();
                }
            }

            let (tile_id, req1) = state.pending.lock().remove(0);
            // SAFETY: live request handle.
            assert_eq!(unsafe { deliver_response(req1, tile_response_error("temporary", false)) }, MLN_STATUS_OK);
            // SAFETY: consumed handle.
            assert_eq!(unsafe { deliver_response(req1, tile_response_missing()) }, MLN_STATUS_INVALID_STATE);

            let inv = Waiter::new();
            // SAFETY: local arguments.
            let status =
                unsafe { mln_map_invalidate_source_tile(map, bv("qs"), tile_id, &raw const inv.descriptor, NO_DIAG) };
            assert_eq!((status, inv.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

            token += 1;
            assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
            let _ = wait_for_result(session);
            while state.pending.lock().is_empty() {
                // SAFETY: live queue handle.
                assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
                if state.pending.lock().is_empty() {
                    std::thread::yield_now();
                }
            }

            let (_, req2) = state.pending.lock().remove(0);
            // SAFETY: live request handle.
            assert_eq!(unsafe { deliver_response(req2, tile_response_empty(zeroed())) }, MLN_STATUS_OK);

            let region = mln_lat_lng_bounds {
                southwest: mln_lat_lng { latitude: -10.0, longitude: -10.0 },
                northeast: mln_lat_lng { latitude: 10.0, longitude: 10.0 },
            };
            let inv_region = Waiter::new();
            // SAFETY: local arguments.
            let status = unsafe {
                mln_map_invalidate_source_region(map, bv("qs"), region, &raw const inv_region.descriptor, NO_DIAG)
            };
            assert_eq!((status, inv_region.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

            token += 1;
            assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
            let _ = wait_for_result(session);
            while state.pending.lock().is_empty() {
                // SAFETY: live queue handle.
                assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
                if state.pending.lock().is_empty() {
                    std::thread::yield_now();
                }
            }

            let (_, req3) = state.pending.lock().remove(0);
            let times = mln_plugin_tile_times {
                fields: MLN_PLUGIN_TILE_TIMES_MODIFIED | MLN_PLUGIN_TILE_TIMES_EXPIRES,
                modified_unix_ms: 1_700_000_000_000,
                expires_unix_ms: 1_800_000_000_000,
            };
            // SAFETY: live request handle and static MVT bytes.
            assert_eq!(unsafe { deliver_response(req3, tile_response_mvt(MVT_POINT_TILE, times)) }, MLN_STATUS_OK);

            render_until_pixel(session, &mut token, 32, [0, 255, 0, 255]);

            let cleared = Waiter::new();
            // SAFETY: local arguments.
            let status = unsafe { mln_map_clear_source_tiles(map, bv("qs"), &raw const cleared.descriptor, NO_DIAG) };
            assert_eq!((status, cleared.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

            token += 1;
            assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
            let _ = wait_for_result(session);
            while state.pending.lock().is_empty() {
                // SAFETY: live queue handle.
                assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
                if state.pending.lock().is_empty() {
                    std::thread::yield_now();
                }
            }
            let (_, req4) = state.pending.lock().remove(0);
            // SAFETY: live request handle.
            assert_eq!(unsafe { deliver_response(req4, tile_response_mlt(b"", zeroed())) }, MLN_STATUS_OK);

            for (_, leftover) in state.pending.lock().drain(..) {
                mln_tile_request_release(leftover);
            }
            release_session(session);
            release_map(map);
            release_runtime(runtime);
            // SAFETY: live handle.
            unsafe { mln_registry_release(reg) };
            while state.releases.load(Ordering::SeqCst) == 0 {
                // SAFETY: live queue handle.
                assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
                if state.releases.load(Ordering::SeqCst) == 0 {
                    std::thread::yield_now();
                }
            }
            assert_eq!(state.releases.load(Ordering::SeqCst), 1);
            assert!(state.cancels.load(Ordering::SeqCst) >= 1);
            mln_delivery_queue_release(queue);
        }

        const GREEN_PNG_1X1: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31,
            21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 96, 248, 207, 240, 31, 0, 4, 1, 1, 255, 113, 235,
            71, 229, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];

        struct RasterSourceState {
            fetches: AtomicUsize,
            releases: Releases,
        }

        unsafe extern "C" fn raster_source_fetch(
            ud: *mut c_void,
            _info: *const mln_plugin_tile_fetch_info,
            request: mln_tile_request,
        ) {
            // SAFETY: `ud` is `&RasterSourceState`.
            unsafe {
                (*ud.cast::<RasterSourceState>()).fetches.fetch_add(1, Ordering::SeqCst);
                let _ = deliver_response(request, tile_response_encoded_image(GREEN_PNG_1X1, zeroed()));
            }
        }

        unsafe extern "C" fn raster_source_release(ud: *mut c_void) {
            // SAFETY: `ud` is `&RasterSourceState`.
            unsafe {
                (*ud.cast::<RasterSourceState>()).releases.add();
            }
        }

        #[test]
        fn plugin_source_raster_delivers_encoded_image() {
            let state: &'static RasterSourceState =
                Box::leak(Box::new(RasterSourceState { fetches: AtomicUsize::new(0), releases: Releases::default() }));

            let (mut builder, mut reg) = (handles::NULL, handles::NULL);
            // SAFETY: local handles and descriptors.
            unsafe {
                assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
                assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
                let opts = mln_plugin_source_type_options {
                    size: size_of::<mln_plugin_source_type_options>() as u32,
                    fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE,
                    name: bv("test.raster-plugin"),
                    kind: MLN_PLUGIN_SOURCE_KIND_RASTER,
                    tile_size: 256,
                    ..zeroed()
                };
                let handler = mln_plugin_source_handler {
                    size: size_of::<mln_plugin_source_handler>() as u32,
                    fetch_tile: Some(raster_source_fetch),
                    cancel_tile: None,
                    user_data: core::ptr::from_ref(state).cast_mut().cast(),
                    release_user_data: Some(raster_source_release),
                    queue: handles::NULL,
                };
                assert_eq!(
                    mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
                    MLN_STATUS_OK
                );
                assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
                mln_registry_builder_release(builder);
            }

            let runtime = create_runtime_with_registry(reg);
            let map = create_map(runtime, &map_options(1.0));
            let style = r#"{
                "version": 8,
                "sources": { "rs": { "type": "test.raster-plugin" } },
                "layers": [
                    { "id": "bg", "type": "background", "paint": { "background-color": "red" } },
                    { "id": "ras", "type": "raster", "source": "rs" }
                ]
            }"#;
            let styled = Waiter::new();
            // SAFETY: local arguments.
            let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
            assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

            let session = attach_offscreen(map, 16, 16);
            let mut token = 1u64;
            assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
            assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);

            render_until_pixel(session, &mut token, 16, [0, 255, 0, 255]);
            assert!(state.fetches.load(Ordering::SeqCst) >= 1);

            release_session(session);
            release_map(map);
            release_runtime(runtime);
            // SAFETY: live handle.
            unsafe { mln_registry_release(reg) };
            assert_eq!(state.releases.wait(), 1);
        }

        unsafe extern "C" fn custom_json_fetch(
            _ud: *mut c_void,
            info: *const mln_plugin_tile_fetch_info,
            request: mln_tile_request,
        ) {
            // SAFETY: `info` is valid for this call.
            unsafe {
                let info = &*info;
                let opts = if !info.options_json.data.is_null() && info.options_json.size > 0 {
                    core::str::from_utf8(core::slice::from_raw_parts(
                        info.options_json.data.cast::<u8>(),
                        info.options_json.size,
                    ))
                    .unwrap_or("")
                } else {
                    ""
                };
                let color = if opts.contains("\"green\"") { "green" } else { "blue" };
                let geojson = format!(
                    r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","geometry":{{"type":"Point","coordinates":[0,0]}},"properties":{{"color":"{color}"}}}}]}}"#
                );
                let _ = deliver_response(request, tile_response_geojson(&geojson, zeroed()));
            }
        }

        #[test]
        fn plugin_source_restyle_with_changed_custom_json_clears_tiles_and_updates_options() {
            let (mut builder, mut reg) = (handles::NULL, handles::NULL);
            // SAFETY: local handles and descriptors.
            unsafe {
                assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
                assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
                let opts = mln_plugin_source_type_options {
                    size: size_of::<mln_plugin_source_type_options>() as u32,
                    name: bv("test.custom-json-source"),
                    kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
                    ..zeroed()
                };
                let handler = mln_plugin_source_handler {
                    size: size_of::<mln_plugin_source_handler>() as u32,
                    fetch_tile: Some(custom_json_fetch),
                    ..zeroed()
                };
                assert_eq!(
                    mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
                    MLN_STATUS_OK
                );
                assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
                mln_registry_builder_release(builder);
            }

            let runtime = create_runtime_with_registry(reg);
            let map = create_map(runtime, &map_options(1.0));
            let style_for = |tag: &str| {
                format!(
                    r#"{{
                        "version": 8,
                        "sources": {{ "s": {{ "type": "test.custom-json-source", "color_tag": "{tag}" }} }},
                        "layers": [
                            {{ "id": "bg", "type": "background", "paint": {{ "background-color": "black" }} }},
                            {{
                                "id": "dots",
                                "type": "circle",
                                "source": "s",
                                "paint": {{
                                    "circle-radius": 32,
                                    "circle-color": ["match", ["get", "color"], "green", "rgb(0, 255, 0)", "rgb(0, 0, 255)"]
                                }}
                            }}
                        ]
                    }}"#
                )
            };

            let styled1 = Waiter::new();
            let s1 = style_for("blue");
            // SAFETY: local arguments.
            let status = unsafe { mln_map_set_style_json(map, bv(&s1), &raw const styled1.descriptor, NO_DIAG) };
            assert_eq!((status, styled1.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

            let session = attach_offscreen(map, 16, 16);
            let mut token = 1u64;
            assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
            assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);
            render_until_pixel(session, &mut token, 16, [0, 0, 255, 255]);

            let styled2 = Waiter::new();
            let s2 = style_for("green");
            // SAFETY: local arguments.
            let status = unsafe { mln_map_set_style_json(map, bv(&s2), &raw const styled2.descriptor, NO_DIAG) };
            assert_eq!((status, styled2.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

            token += 1;
            assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
            let _ = wait_for_result(session);
            render_until_pixel(session, &mut token, 16, [0, 255, 0, 255]);

            release_session(session);
            release_map(map);
            release_runtime(runtime);
            // SAFETY: live handle.
            unsafe { mln_registry_release(reg) };
        }

        unsafe extern "C" fn dummy_source_fetch(
            _ud: *mut c_void,
            _info: *const mln_plugin_tile_fetch_info,
            request: mln_tile_request,
        ) {
            mln_tile_request_release(request);
        }

        unsafe extern "C" fn count_release_user_data(ud: *mut c_void) {
            // SAFETY: `ud` points to `&AtomicUsize`.
            unsafe { (*ud.cast::<AtomicUsize>()).fetch_add(1, Ordering::SeqCst) };
        }

        #[test]
        fn extract_registry_retains_source_callbacks_after_handle_release() {
            let releases = AtomicUsize::new(0);
            let (mut builder, mut reg) = (handles::NULL, handles::NULL);
            // SAFETY: local handles and descriptors.
            unsafe {
                assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
                let opts = mln_plugin_source_type_options {
                    size: size_of::<mln_plugin_source_type_options>() as u32,
                    name: bv("test.extracted-source"),
                    kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
                    ..zeroed()
                };
                let handler = mln_plugin_source_handler {
                    size: size_of::<mln_plugin_source_handler>() as u32,
                    fetch_tile: Some(dummy_source_fetch),
                    cancel_tile: None,
                    user_data: (&raw const releases).cast_mut().cast(),
                    release_user_data: Some(count_release_user_data),
                    queue: handles::NULL,
                };
                assert_eq!(
                    mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
                    MLN_STATUS_OK
                );
                assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
                mln_registry_builder_release(builder);
            }

            let extracted = crate::extract_registry(reg).expect("extract live registry");
            // SAFETY: live handle.
            unsafe { mln_registry_release(reg) };
            assert_eq!(
                releases.load(Ordering::SeqCst),
                0,
                "source callbacks must remain alive while ExtractedRegistry is held"
            );
            let _arc = extracted.registry();
            drop(extracted);
            assert_eq!(releases.load(Ordering::SeqCst), 1);
        }
    }
}
