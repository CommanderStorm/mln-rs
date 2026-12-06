//! `map.h`: maps' lifecycle, snapshots, size, command groups, styles by URL
//! or JSON, event masks and feature state.

use std::sync::Arc;

use ::mln_engine::map::{MapMode, MapSnapshot, TerrainOptions, TerrainSkirtLength};
use ::mln_runtime::{Applied, EventMask, FeatureState, FeatureStateSelector, MapOptions};
use mln_style::feature::{Identifier, Value};
use mln_style::geo::LatLngBounds;
use mln_style::size::Size;

use crate::buffer::LentText;
use crate::completion::{self, CompletionValue, Generations, PendingCompletion};
use crate::error::Error;
use crate::generated::abi::{KNOWN_FEATURE_STATE_SELECTOR_FIELDS, KNOWN_MAP_OPTION_FIELDS};
use crate::generated::types::{
    MLN_FEATURE_ID_TYPE_DOUBLE, MLN_FEATURE_ID_TYPE_INT, MLN_FEATURE_ID_TYPE_STRING, MLN_FEATURE_ID_TYPE_UINT,
    MLN_FEATURE_STATE_SELECTOR_FEATURE_ID, MLN_MAP_MODE_CONTINUOUS, MLN_MAP_MODE_STATIC, MLN_MAP_MODE_TILE,
    MLN_MAP_OPTION_EVENT_MASK, MLN_MAP_OPTION_LOCAL_IDEOGRAPHS_ENABLED, MLN_MAP_OPTION_SYSTEM_FONTS_ENABLED,
    MLN_MAP_OPTION_TERRAIN_DRAPE_MEMORY_LIMIT, MLN_MAP_OPTION_TERRAIN_SKIRT_LENGTH, MLN_MAP_OPTION_TILE_CACHE_ENABLED,
    MLN_TERRAIN_SKIRT_LENGTH_AUTO, MLN_TERRAIN_SKIRT_LENGTH_NONE, MLN_TILE_LOD_MODE_DEFAULT,
    MLN_TILE_LOD_MODE_DISTANCE, mln_buffer_view, mln_camera_bounds, mln_completion, mln_diagnostic,
    mln_feature_state_selector, mln_free_camera, mln_lat_lng_bounds, mln_logical_extent, mln_map, mln_map_options,
    mln_map_snapshot, mln_map_tile_settings, mln_quaternion, mln_runtime, mln_runtime_event_flags, mln_status,
    mln_vec3,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::runtime::{self, MapHandles};
use crate::{abi, buffer, geo, parse_thread, projection};

pub(crate) struct MapObject {
    pub(crate) map: ::mln_runtime::Map,
    /// The handles of the runtime's maps, which this map's entry leaves once
    /// it is released.
    handles: Arc<MapHandles>,
    /// Keeps the runtime's registry callback registrations alive while this map
    /// lives.
    pub(crate) keep_alive: crate::registry::KeepAlive,
    /// The scale factor as the caller created the map with, which the map's
    /// views report rather than its single-precision pixel ratio.
    pub(crate) scale_factor: f64,
}

/// The scale factor that the caller gave for one that the runtime reports:
/// the map's first, `initial`, which the runtime keeps at single precision,
/// or one that a session's resize gave the runtime as it is.
pub(crate) fn exact_scale_factor(initial: f64, reported: f64) -> f64 {
    if reported == f64::from(initial as f32) { initial } else { reported }
}

static MAPS: HandleTable<MapObject> = HandleTable::new(HandleKind::Map);

/// The map that `map` names.
pub(crate) fn resolve(map: mln_map) -> Result<Arc<MapObject>, Error> {
    MAPS.get(map)
}

/// The generations of the map's latest snapshot, which a query or a failed
/// command reports, as do the failure's events.
pub(crate) fn snapshot_generations(map: &::mln_runtime::Map) -> Generations {
    map.snapshot().map_or(Generations::default(), |snapshot| Generations {
        snapshot: snapshot.generation,
        render_update: snapshot.update_generation,
    })
}

/// The generations that a command's completion reports: those it applied
/// at, or for a failure, those of the map's latest snapshot.
pub(crate) fn generations(map: &::mln_runtime::Map, result: &Result<Applied, mln_style::error::Error>) -> Generations {
    match result {
        Ok(applied) => Generations { snapshot: applied.generation, render_update: applied.render_update_generation },
        Err(_) => snapshot_generations(map),
    }
}

/// Sends a map command, which takes an optional completion.
///
/// # Safety
///
/// `completion` is null or valid for the header's use of it.
pub(crate) unsafe fn command(
    map: mln_map,
    completion: *const mln_completion,
    send: impl FnOnce(&::mln_runtime::Map) -> Result<::mln_runtime::Completion<Applied>, mln_style::error::Error>,
) -> Result<(), Error> {
    let object = resolve(map)?;
    // SAFETY: the caller's contract.
    let pending = unsafe { PendingCompletion::optional(completion) }?;
    let Some(pending) = pending else {
        let _discarded = send(&object.map.discarding_results(|error| completion::log_discarded(&error.into())))?;
        return Ok(());
    };
    let sent = send(&object.map)?;
    let map = object.map.clone();
    completion::forward(sent, Some(pending.accept()), move |result| {
        let generations = generations(&map, &result);
        (result.map(drop).map_err(Error::from), generations)
    });
    Ok(())
}

/// Sends a map query, which needs a completion for its result.
///
/// # Safety
///
/// `completion` is null or valid for the header's use of it.
pub(crate) unsafe fn query<T: Send + 'static, V: CompletionValue>(
    map: mln_map,
    completion: *const mln_completion,
    send: impl FnOnce(&::mln_runtime::Map) -> Result<::mln_runtime::Completion<T>, mln_style::error::Error>,
    value: impl FnOnce(T) -> V + Send + 'static,
) -> Result<(), Error> {
    let object = resolve(map)?;
    // SAFETY: the caller's contract.
    let pending = unsafe { PendingCompletion::new(completion) }?;
    let sent = send(&object.map)?;
    let map = object.map.clone();
    completion::forward(sent, Some(pending.accept()), move |result| {
        let generations = snapshot_generations(&map);
        (result.map(value).map_err(Error::from), generations)
    });
    Ok(())
}

/// The runtime layer's options for a caller's `mln_map_options`, and the
/// scale factor they give.
///
/// # Safety
///
/// `options` is null or points to a readable `mln_map_options` of the size it
/// declares, whose views are valid.
unsafe fn map_options(options: *const mln_map_options) -> Result<(MapOptions, f64), Error> {
    // SAFETY: the caller's contract.
    let options = unsafe { abi::read_sized(options) }?;
    let fields = abi::Fields::new(options.fields, KNOWN_MAP_OPTION_FIELDS, "mln_map_options.fields")?;
    let event_mask = match fields.get(MLN_MAP_OPTION_EVENT_MASK, options.event_mask) {
        None => EventMask::ALL,
        Some(bits) => EventMask::from_bits(bits)
            .ok_or_else(|| Error::invalid_argument("mln_map_options.event_mask contains unknown bits"))?,
    };
    let extent = options.initial_extent;
    if extent.width == 0 || extent.height == 0 || !extent.scale_factor.is_finite() || extent.scale_factor <= 0.0 {
        return Err(Error::invalid_argument("initial extent dimensions and scale factor must be positive"));
    }
    let mode = match abi::enum_value(options.map_mode, MLN_MAP_MODE_CONTINUOUS..=MLN_MAP_MODE_TILE, "map_mode")? {
        MLN_MAP_MODE_STATIC => MapMode::Static,
        MLN_MAP_MODE_TILE => MapMode::Tile,
        _ => MapMode::Continuous,
    };
    let mut terrain = TerrainOptions::default();
    if let Some(length) = fields.get(MLN_MAP_OPTION_TERRAIN_SKIRT_LENGTH, options.terrain_skirt_length) {
        let range = MLN_TERRAIN_SKIRT_LENGTH_AUTO..=MLN_TERRAIN_SKIRT_LENGTH_NONE;
        terrain.skirt_length = match abi::enum_value(length, range, "terrain_skirt_length")? {
            MLN_TERRAIN_SKIRT_LENGTH_NONE => TerrainSkirtLength::None,
            _ => TerrainSkirtLength::Auto,
        };
    }
    terrain.drape_memory_limit =
        fields.get(MLN_MAP_OPTION_TERRAIN_DRAPE_MEMORY_LIMIT, options.terrain_drape_memory_limit);
    // SAFETY: the caller's contract.
    let faces = unsafe { buffer::text(options.fallback_font_faces, "mln_map_options.fallback_font_faces") }?;
    let fallback_font_faces = if faces.is_empty() {
        None
    } else {
        // Checked here, so that the call fails rather than the map's
        // creation, and on the parse thread, which has the stack for it.
        let json = faces.to_owned();
        let parsed = parse_thread::run(move || mln_style::parse_fallback_font_faces(&json).map(drop))?;
        parsed.map_err(|error| {
            Error::invalid_argument(format!("mln_map_options.fallback_font_faces is invalid: {}", error.message))
        })?;
        Some(faces.to_owned())
    };
    let options = MapOptions {
        map: ::mln_engine::map::MapOptions {
            map_mode: mode,
            size: Size::new(extent.width, extent.height),
            pixel_ratio: extent.scale_factor as f32,
            terrain,
            ..Default::default()
        },
        event_mask,
        fallback_font_faces,
        system_fonts: fields.get(MLN_MAP_OPTION_SYSTEM_FONTS_ENABLED, options.system_fonts_enabled).unwrap_or(true),
        local_ideographs: fields
            .get(MLN_MAP_OPTION_LOCAL_IDEOGRAPHS_ENABLED, options.local_ideographs_enabled)
            .unwrap_or(true),
        tile_cache_enabled: fields.get(MLN_MAP_OPTION_TILE_CACHE_ENABLED, options.tile_cache_enabled).unwrap_or(true),
    };
    Ok((options, extent.scale_factor))
}

/// `mln_runtime_create_map()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_create_map(
    runtime: mln_runtime,
    options: *const mln_map_options,
    out_map: *mut mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let (options, scale_factor) = unsafe { map_options(options) }?;
        // SAFETY: the caller's contract.
        let out_map = unsafe { handles::out_handle(out_map, "out_map") }?;
        let runtime = runtime::resolve(runtime)?;
        // SAFETY: the caller's contract.
        let pending = unsafe { PendingCompletion::new(completion) }?;
        let (handle, created) = {
            // The runtime's events find the map's handle once this lock goes,
            // including the events of its creation.
            let mut handles = runtime.maps.lock();
            let (map, created) = runtime.runtime.create_map(options)?;
            let id = map.id();
            let handle = MAPS.insert(Arc::new(MapObject {
                map,
                handles: Arc::clone(&runtime.maps),
                keep_alive: Arc::clone(&runtime.keep_alive),
                scale_factor,
            }))?;
            handles.insert(id, handle);
            (handle, created)
        };
        // The completion may run before this call returns, and the caller may
        // read the handle there.
        *out_map = handle;
        completion::forward(created, Some(pending.accept()), |result| {
            let generations = match &result {
                Ok(applied) => {
                    Generations { snapshot: applied.generation, render_update: applied.render_update_generation }
                }
                Err(_) => Generations::default(),
            };
            (result.map(drop).map_err(Error::from), generations)
        });
        Ok(())
    })
}

/// Lets go of a released map's handle: it leaves the table now, and the
/// runtime's table once the map's last events are out, when `completion`
/// runs too.
fn retire(
    map: mln_map,
    object: &MapObject,
    released: ::mln_runtime::Completion<()>,
    completion: Option<completion::Completion>,
) {
    // A caller that released the map at the same time lost to this one.
    let _ = MAPS.remove(map);
    let id = object.map.id();
    let handles = Arc::clone(&object.handles);
    let keep_alive = Arc::clone(&object.keep_alive);
    released.on_complete(move |result| {
        handles.lock().remove(&id);
        drop(keep_alive);
        if let Some(completion) = completion {
            completion.complete(result.map_err(Error::from), Generations::default());
        }
    });
}

/// `mln_map_release()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_release(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let pending = unsafe { PendingCompletion::new(completion) }?;
        let object = resolve(map)?;
        // A map that can't be released keeps its handle, and the caller its
        // completion.
        let released = object.map.release()?;
        retire(map, &object, released, Some(pending.accept()));
        Ok(())
    })
}

/// `mln_map_dispose()`.
///
/// # Safety
///
/// `out_diagnostic` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_dispose(map: mln_map, out_diagnostic: *mut mln_diagnostic) -> mln_status {
    export!(out_diagnostic, { dispose(map) })
}

/// Releases `map` whatever its state, without waiting, as
/// `mln_map_dispose()` does.
pub(crate) fn dispose(map: mln_map) -> Result<(), Error> {
    let object = resolve(map)?;
    let disposed = object.map.dispose()?;
    retire(map, &object, disposed, None);
    Ok(())
}

fn from_snapshot(snapshot: &MapSnapshot, event_mask: mln_runtime_event_flags) -> mln_map_snapshot {
    let tile = &snapshot.tile;
    let bounds = &snapshot.bounds;
    let area = bounds.bounds.unwrap_or_else(LatLngBounds::world);
    let [x, y, z] = snapshot.free_camera.position.to_array();
    let [qx, qy, qz, qw] = snapshot.free_camera.orientation.to_array();
    mln_map_snapshot {
        size: size_of::<mln_map_snapshot>() as u32,
        generation: snapshot.generation,
        fully_loaded: snapshot.fully_loaded,
        gesture_in_progress: snapshot.gesture_in_progress,
        transition_in_progress: snapshot.transition_in_progress,
        event_mask,
        latest_render_update_generation: snapshot.update_generation,
        tile: mln_map_tile_settings {
            prefetch_zoom_delta: u32::from(tile.prefetch_zoom_delta),
            lod_min_radius: tile.lod_min_radius,
            lod_scale: tile.lod_scale,
            lod_pitch_threshold: tile.lod_pitch_threshold,
            lod_zoom_shift: tile.lod_zoom_shift,
            lod_mode: match tile.lod_mode {
                ::mln_engine::tile_store::TileLodMode::Default => MLN_TILE_LOD_MODE_DEFAULT,
                ::mln_engine::tile_store::TileLodMode::Distance => MLN_TILE_LOD_MODE_DISTANCE,
            },
        },
        bounds: mln_camera_bounds {
            bounds: mln_lat_lng_bounds {
                southwest: geo::from_lat_lng(area.southwest()),
                northeast: geo::from_lat_lng(area.northeast()),
            },
            unbounded: bounds.bounds.is_none(),
            min_zoom: bounds.min_zoom,
            max_zoom: bounds.max_zoom,
            min_pitch: bounds.min_pitch,
            max_pitch: bounds.max_pitch,
        },
        free_camera: mln_free_camera {
            position: mln_vec3 { x, y, z },
            orientation: mln_quaternion { x: qx, y: qy, z: qz, w: qw },
        },
        view: projection::from_map_view(&snapshot.view),
        globe_rendering: snapshot.globe_rendering,
    }
}

/// `mln_map_get_snapshot()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_snapshot(
    map: mln_map,
    out_snapshot: *mut mln_map_snapshot,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_snapshot), {
        let object = resolve(map)?;
        let snapshot = object.map.snapshot()?;
        let mut snapshot = from_snapshot(&snapshot, object.map.event_mask().bits());
        snapshot.view.extent.scale_factor = exact_scale_factor(object.scale_factor, object.map.scale_factor());
        // SAFETY: the caller's contract.
        unsafe { abi::write_sized(out_snapshot, &snapshot) }
    })
}

/// `mln_map_resize()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_resize(
    map: mln_map,
    extent: mln_logical_extent,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let extent = ::mln_runtime::LogicalExtent::new(Size::new(extent.width, extent.height), extent.scale_factor);
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.resize(extent)) }
    })
}

/// `mln_map_request_repaint()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_request_repaint(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, ::mln_runtime::Map::request_repaint) }
    })
}

/// `mln_map_begin_command_group()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_begin_command_group(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, ::mln_runtime::Map::begin_command_group) }
    })
}

/// `mln_map_end_command_group()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_end_command_group(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, ::mln_runtime::Map::end_command_group) }
    })
}

/// `mln_map_set_event_mask()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_event_mask(
    map: mln_map,
    mask: mln_runtime_event_flags,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let mask =
            EventMask::from_bits(mask).ok_or_else(|| Error::invalid_argument("event mask contains unknown bits"))?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_event_mask(mask)) }
    })
}

/// `mln_map_set_style_url()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_url(
    map: mln_map,
    url: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let url = unsafe { buffer::text(url, "style URL") }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_style_url(url)) }
    })
}

/// `mln_map_set_style_json()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_json(
    map: mln_map,
    json: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let json = unsafe { buffer::text(json, "style JSON") }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_style_json(json)) }
    })
}

/// `mln_map_get_loaded_style_json()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_loaded_style_json(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { query(map, completion, ::mln_runtime::Map::loaded_style_json, |json| LentText::new(&json)) }
    })
}

/// `mln_map_get_style_url()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_url(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe {
            query(map, completion, ::mln_runtime::Map::style_url, |url| {
                LentText::new(url.as_deref().unwrap_or_default())
            })
        }
    })
}

/// `mln_map_request_still_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_request_still_image(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { query(map, completion, ::mln_runtime::Map::request_still_image, |()| ()) }
    })
}

// MARK: - Feature state

/// The text of a caller's view, which may be empty but never null with a
/// size.
///
/// # Safety
///
/// As for [`buffer::text`].
unsafe fn selector_text(view: mln_buffer_view, name: &str) -> Result<String, Error> {
    if view.data.is_null() && view.size != 0 {
        return Err(Error::invalid_argument(format!("{name} must not be null")));
    }
    // SAFETY: the caller's contract.
    unsafe { buffer::text(view, name) }.map(str::to_owned)
}

/// The runtime layer's selector for a caller's `mln_feature_state_selector`.
///
/// # Safety
///
/// `selector` is null or points to a readable selector of the size it
/// declares, whose views are valid.
unsafe fn selector(selector: *const mln_feature_state_selector) -> Result<FeatureStateSelector, Error> {
    if selector.is_null() {
        return Err(Error::invalid_argument("feature state selector must not be null"));
    }
    // SAFETY: the caller's contract.
    let selector = unsafe { abi::read_sized(selector) }?;
    if selector.fields & !KNOWN_FEATURE_STATE_SELECTOR_FIELDS != 0 {
        return Err(Error::invalid_argument("feature state selector has unknown fields"));
    }
    // SAFETY: the caller's contract, for each view.
    let (source_id, source_layer_id, state_key) = unsafe {
        (
            selector_text(selector.source_id, "feature state source_id")?,
            selector_text(selector.source_layer_id, "feature state source_layer_id")?,
            selector_text(selector.state_key, "feature state state_key")?,
        )
    };
    let feature_id = if selector.fields & MLN_FEATURE_STATE_SELECTOR_FEATURE_ID == 0 {
        None
    } else {
        let id = selector.feature_id;
        // SAFETY: each arm reads the member that `type_` names.
        Some(unsafe {
            match id.type_ {
                MLN_FEATURE_ID_TYPE_STRING => {
                    Identifier::String(selector_text(id.data.string_value, "feature_id string_value")?)
                }
                MLN_FEATURE_ID_TYPE_UINT => Identifier::Uint(id.data.uint_value),
                MLN_FEATURE_ID_TYPE_INT => Identifier::Int(id.data.int_value),
                MLN_FEATURE_ID_TYPE_DOUBLE => Identifier::Double(id.data.double_value),
                _ => return Err(Error::invalid_argument("feature_id has an unknown type")),
            }
        })
    };
    Ok(FeatureStateSelector {
        source_id,
        source_layer_id: Some(source_layer_id).filter(|id| !id.is_empty()),
        feature_id,
        state_key: Some(state_key).filter(|key| !key.is_empty()),
    })
}

/// The state that the JSON object `json` holds, parsed on the parse thread.
fn feature_state(json: &str) -> Result<FeatureState, Error> {
    if json.is_empty() {
        return Err(Error::invalid_argument("feature state must not be empty"));
    }
    let json = json.to_owned();
    parse_thread::run(move || match serde_json::from_str(&json) {
        Ok(serde_json::Value::Object(members)) => Ok(members
            .iter()
            .map(|(key, member)| (key.clone(), mln_style::conversion::json_to_value(member)))
            .collect()),
        Ok(_) => Err(Error::invalid_argument("feature state must be a JSON object")),
        Err(error) => Err(Error::invalid_argument(format!("feature state isn't valid JSON: {error}"))),
    })?
}

/// `mln_map_set_feature_state()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_feature_state(
    map: mln_map,
    selector: *const mln_feature_state_selector,
    state: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let selector = unsafe { self::selector(selector) }?;
        // SAFETY: the caller's contract.
        let state = feature_state(unsafe { buffer::text(state, "feature state") }?)?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_feature_state(&selector, state)) }
    })
}

/// `mln_map_get_feature_state()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_feature_state(
    map: mln_map,
    selector: *const mln_feature_state_selector,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let selector = unsafe { self::selector(selector) }?;
        // SAFETY: the caller's contract.
        unsafe {
            query(
                map,
                completion,
                |map| map.feature_state(&selector),
                |state| {
                    let json = mln_style::conversion::value_to_json(&Value::Object(state));
                    LentText::new(&json.to_string())
                },
            )
        }
    })
}

/// `mln_map_remove_feature_state()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_remove_feature_state(
    map: mln_map,
    selector: *const mln_feature_state_selector,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let selector = unsafe { self::selector(selector) }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.remove_feature_state(&selector)) }
    })
}

/// `mln_map_invalidate_expression_functions()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_expression_functions(
    map: mln_map,
    function_names: *const mln_buffer_view,
    function_count: usize,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let names = if function_count == 0 {
            Vec::new()
        } else if function_names.is_null() {
            return Err(Error::invalid_argument("function_names must not be null when function_count is nonzero"));
        } else {
            // SAFETY: non-null with `function_count > 0`, and caller's contract.
            let views = unsafe { core::slice::from_raw_parts(function_names, function_count) };
            let mut names = Vec::with_capacity(views.len());
            for view in views {
                // SAFETY: caller's contract.
                let name = unsafe { buffer::text(*view, "function_names") }?;
                if name.is_empty() {
                    return Err(Error::invalid_argument("function_names must not contain an empty name"));
                }
                names.push(name.to_owned());
            }
            names
        };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, move |map| map.invalidate_expression_functions(names)) }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::generated::types::MLN_STATUS_OK;
    use crate::runtime::tests::Waiter;

    const NO_DIAGNOSTIC: *mut mln_diagnostic = core::ptr::null_mut();

    pub(crate) fn options(scale_factor: f64) -> mln_map_options {
        // SAFETY: zeros are valid options, which the fields below complete.
        let mut options: mln_map_options = unsafe { core::mem::zeroed() };
        options.size = size_of::<mln_map_options>() as u32;
        options.initial_extent = mln_logical_extent { width: 64, height: 32, scale_factor };
        options
    }

    pub(crate) fn create_map(runtime: mln_runtime, options: &mln_map_options) -> mln_map {
        let waiter = Waiter::new();
        let mut map = 0;
        // SAFETY: local arguments.
        let status = unsafe {
            mln_runtime_create_map(runtime, options, &raw mut map, &raw const waiter.descriptor, NO_DIAGNOSTIC)
        };
        assert_eq!(status, MLN_STATUS_OK);
        assert_eq!(waiter.status(), MLN_STATUS_OK);
        map
    }

    pub(crate) fn release_map(map: mln_map) {
        let waiter = Waiter::new();
        // SAFETY: a local completion.
        assert_eq!(unsafe { mln_map_release(map, &raw const waiter.descriptor, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(waiter.status(), MLN_STATUS_OK);
    }

    pub(crate) fn view(text: &str) -> mln_buffer_view {
        mln_buffer_view { data: text.as_ptr().cast(), size: text.len() }
    }

    /// Each terrain option is read only with its bit, and otherwise takes
    /// the map's default.
    #[test]
    fn terrain_options_take_the_defaults_without_their_bits() {
        let read = |options: mln_map_options| {
            // SAFETY: local options without views.
            let (options, _) = unsafe { map_options(&raw const options) }.unwrap();
            options.map.terrain
        };
        let garbage = mln_map_options { terrain_skirt_length: 9, terrain_drape_memory_limit: 1, ..options(1.0) };
        assert_eq!(read(garbage), TerrainOptions::default());
        let set = mln_map_options {
            fields: MLN_MAP_OPTION_TERRAIN_SKIRT_LENGTH | MLN_MAP_OPTION_TERRAIN_DRAPE_MEMORY_LIMIT,
            terrain_skirt_length: MLN_TERRAIN_SKIRT_LENGTH_NONE,
            terrain_drape_memory_limit: 1 << 20,
            ..options(1.0)
        };
        let expected = TerrainOptions { skirt_length: TerrainSkirtLength::None, drape_memory_limit: Some(1 << 20) };
        assert_eq!(read(set), expected);
    }

    /// System fonts and local ideographs are on unless their bit is set
    /// with the setting off.
    #[test]
    fn font_settings_are_on_unless_the_options_turn_them_off() {
        type Setting = (u32, fn(&mut mln_map_options), fn(&MapOptions) -> bool);
        let settings: [Setting; 2] = [
            (
                MLN_MAP_OPTION_SYSTEM_FONTS_ENABLED,
                |options| options.system_fonts_enabled = true,
                |options| options.system_fonts,
            ),
            (
                MLN_MAP_OPTION_LOCAL_IDEOGRAPHS_ENABLED,
                |options| options.local_ideographs_enabled = true,
                |options| options.local_ideographs,
            ),
        ];
        let read = |options: mln_map_options, setting: fn(&MapOptions) -> bool| {
            // SAFETY: local options without views.
            let (options, _) = unsafe { map_options(&raw const options) }.unwrap();
            setting(&options)
        };
        for (bit, enable, setting) in settings {
            assert!(read(options(1.0), setting), "{bit:#x}");
            let mut off = mln_map_options { fields: bit, ..options(1.0) };
            assert!(!read(off, setting), "{bit:#x}");
            enable(&mut off);
            assert!(read(off, setting), "{bit:#x}");
        }
    }
}
