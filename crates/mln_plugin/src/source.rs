//! Safe Rust traits, async [`TileRequest`] RAII handle, and map invalidation
//! helpers over `plugin_source.h`.

use core::ffi::c_void;
use core::slice;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::error::{Result, check_diagnostic, new_diagnostic};
use crate::sys;
use crate::types::{CanonicalTileId, LatLng, LatLngBounds, RasterEncoding, TileNecessity, TileScheme, TileTimes};

// ---------------------------------------------------------------------------
// Options & callback info
// ---------------------------------------------------------------------------

/// GeoJSON tiling defaults for a [`SourceKindOptions::Geometry`] plugin source.
#[derive(Clone, Copy, Debug, Default)]
pub struct GeometrySourceOptions {
    pub buffer: Option<u32>,
    pub tolerance: Option<f64>,
    pub clip: Option<bool>,
    pub wrap: Option<bool>,
}

impl GeometrySourceOptions {
    #[must_use]
    pub const fn new() -> Self {
        Self { buffer: None, tolerance: None, clip: None, wrap: None }
    }

    #[must_use]
    pub const fn buffer(mut self, buffer: u32) -> Self {
        self.buffer = Some(buffer);
        self
    }

    #[must_use]
    pub const fn tolerance(mut self, tolerance: f64) -> Self {
        self.tolerance = Some(tolerance);
        self
    }

    #[must_use]
    pub const fn clip(mut self, clip: bool) -> Self {
        self.clip = Some(clip);
        self
    }

    #[must_use]
    pub const fn wrap(mut self, wrap: bool) -> Self {
        self.wrap = Some(wrap);
        self
    }

    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_geometry_source_options {
        let mut fields = 0u32;
        let buffer = match self.buffer {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER;
                v
            }
            None => 128,
        };
        let tolerance = match self.tolerance {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE;
                v
            }
            None => 0.375,
        };
        let clip = match self.clip {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP;
                v
            }
            None => false,
        };
        let wrap = match self.wrap {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP;
                v
            }
            None => false,
        };
        sys::mln_plugin_geometry_source_options { fields, buffer, tolerance, clip, wrap }
    }
}

/// Elevation defaults for a [`SourceKindOptions::RasterDem`] plugin source.
#[derive(Clone, Copy, Debug, Default)]
pub struct RasterDemSourceOptions {
    pub encoding: Option<RasterEncoding>,
}

impl RasterDemSourceOptions {
    #[must_use]
    pub const fn new() -> Self {
        Self { encoding: None }
    }

    #[must_use]
    pub const fn encoding(mut self, encoding: RasterEncoding) -> Self {
        self.encoding = Some(encoding);
        self
    }

    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_raster_dem_source_options {
        let mut fields = 0u32;
        let encoding = match self.encoding {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING;
                v.to_raw()
            }
            None => sys::MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX,
        };
        sys::mln_plugin_raster_dem_source_options { fields, encoding }
    }
}

/// Kind of tiles a plugin source supplies together with its kind-specific defaults.
#[derive(Clone, Copy, Debug)]
pub enum SourceKindOptions {
    Geometry(GeometrySourceOptions),
    Raster,
    RasterDem(RasterDemSourceOptions),
}

/// Configuration and defaults for registering a [`SourcePlugin`].
///
/// When style JSON creates a source of this type, standard members (`minzoom`,
/// `maxzoom`, `tileSize`, `scheme`, `bounds`, `attribution`, and kind-specific
/// members such as `encoding`, `buffer`, `tolerance`, `clip`, and `wrap`)
/// override these defaults for that source instance, while the raw JSON object
/// is passed to [`SourcePlugin::fetch_tile`] and [`SourcePlugin::cancel_tile`].
#[derive(Clone, Copy, Debug)]
pub struct SourceTypeOptions<'a> {
    pub name: &'a str,
    pub kind: SourceKindOptions,
    pub min_zoom: Option<f64>,
    pub max_zoom: Option<f64>,
    pub tile_size: Option<u32>,
    pub scheme: Option<TileScheme>,
    pub bounds: Option<LatLngBounds>,
    pub attribution: Option<&'a str>,
    pub fetches_optional: Option<bool>,
}

impl<'a> SourceTypeOptions<'a> {
    #[must_use]
    pub const fn new(name: &'a str, kind: SourceKindOptions) -> Self {
        Self {
            name,
            kind,
            min_zoom: None,
            max_zoom: None,
            tile_size: None,
            scheme: None,
            bounds: None,
            attribution: None,
            fetches_optional: None,
        }
    }

    /// Creates options for a geometry (GeoJSON / MVT / MLT) plugin source with default tiling options.
    #[must_use]
    pub const fn geometry(name: &'a str) -> Self {
        Self::new(name, SourceKindOptions::Geometry(GeometrySourceOptions::new()))
    }

    /// Creates options for a raster image plugin source.
    #[must_use]
    pub const fn raster(name: &'a str) -> Self {
        Self::new(name, SourceKindOptions::Raster)
    }

    /// Creates options for a raster-DEM plugin source with default elevation options.
    #[must_use]
    pub const fn raster_dem(name: &'a str) -> Self {
        Self::new(name, SourceKindOptions::RasterDem(RasterDemSourceOptions::new()))
    }

    #[must_use]
    pub const fn min_zoom(mut self, min_zoom: f64) -> Self {
        self.min_zoom = Some(min_zoom);
        self
    }

    #[must_use]
    pub const fn max_zoom(mut self, max_zoom: f64) -> Self {
        self.max_zoom = Some(max_zoom);
        self
    }

    #[must_use]
    pub const fn tile_size(mut self, tile_size: u32) -> Self {
        self.tile_size = Some(tile_size);
        self
    }

    #[must_use]
    pub const fn scheme(mut self, scheme: TileScheme) -> Self {
        self.scheme = Some(scheme);
        self
    }

    #[must_use]
    pub const fn bounds(mut self, bounds: LatLngBounds) -> Self {
        self.bounds = Some(bounds);
        self
    }

    #[must_use]
    pub const fn attribution(mut self, attribution: &'a str) -> Self {
        self.attribution = Some(attribution);
        self
    }

    #[must_use]
    pub const fn fetches_optional(mut self, fetches_optional: bool) -> Self {
        self.fetches_optional = Some(fetches_optional);
        self
    }

    #[must_use]
    fn to_raw(self) -> sys::mln_plugin_source_type_options {
        let mut fields = 0u32;
        let min_zoom = match self.min_zoom {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM;
                v
            }
            None => 0.0,
        };
        let max_zoom = match self.max_zoom {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM;
                v
            }
            None => 22.0,
        };
        let tile_size = match self.tile_size {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE;
                v
            }
            None => 512,
        };
        let scheme = match self.scheme {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME;
                v.to_raw()
            }
            None => sys::MLN_PLUGIN_TILE_SCHEME_XYZ,
        };
        let bounds = match self.bounds {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS;
                v.into()
            }
            None => {
                LatLngBounds { southwest: LatLng::new(-85.051_129, -180.0), northeast: LatLng::new(85.051_129, 180.0) }
                    .into()
            }
        };
        let attribution = match self.attribution {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_ATTRIBUTION;
                sys::mln_buffer_view::from_str(v)
            }
            None => sys::mln_buffer_view::empty(),
        };
        let fetches_optional = match self.fetches_optional {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_FETCHES_OPTIONAL;
                v
            }
            None => false,
        };
        let (kind, kind_options) = match self.kind {
            SourceKindOptions::Geometry(geom) => {
                (sys::MLN_PLUGIN_SOURCE_KIND_GEOMETRY, sys::mln_plugin_source_kind_options { geometry: geom.to_raw() })
            }
            SourceKindOptions::Raster => (
                sys::MLN_PLUGIN_SOURCE_KIND_RASTER,
                // SAFETY: all-zero union is valid for the empty RASTER variant.
                unsafe { core::mem::zeroed() },
            ),
            SourceKindOptions::RasterDem(dem) => (
                sys::MLN_PLUGIN_SOURCE_KIND_RASTER_DEM,
                sys::mln_plugin_source_kind_options { raster_dem: dem.to_raw() },
            ),
        };
        sys::mln_plugin_source_type_options {
            size: size_of::<sys::mln_plugin_source_type_options>() as u32,
            fields,
            name: sys::mln_buffer_view::from_str(self.name),
            kind,
            kind_options,
            min_zoom,
            max_zoom,
            tile_size,
            scheme,
            bounds,
            attribution,
            fetches_optional,
        }
    }
}

/// Answer passed to [`TileRequest::deliver`].
#[derive(Clone, Copy, Debug)]
pub enum TileResponse<'a> {
    /// UTF-8 GeoJSON payload for a geometry source.
    GeoJson { json: &'a str, times: TileTimes },
    /// Mapbox Vector Tile bytes for a geometry source; empty delivers an empty tile.
    Mvt { bytes: &'a [u8], times: TileTimes },
    /// MapLibre Tile bytes for a geometry source; empty delivers an empty tile.
    Mlt { bytes: &'a [u8], times: TileTimes },
    /// Encoded image bytes (PNG, JPEG, or WebP) for a raster or raster-dem source.
    EncodedImage { bytes: &'a [u8], times: TileTimes },
    /// Valid empty tile for any source kind.
    Empty { times: TileTimes },
    /// No tile at this ID; allows the map to fall back to ancestor tiles.
    Missing,
    /// Tile load failure with message and retry flag.
    Error { message: &'a str, retrying: bool },
}

impl<'a> TileResponse<'a> {
    #[must_use]
    pub const fn geojson(json: &'a str) -> Self {
        Self::GeoJson { json, times: TileTimes { modified_unix_ms: None, expires_unix_ms: None } }
    }

    #[must_use]
    pub const fn mvt(bytes: &'a [u8]) -> Self {
        Self::Mvt { bytes, times: TileTimes { modified_unix_ms: None, expires_unix_ms: None } }
    }

    #[must_use]
    pub const fn mlt(bytes: &'a [u8]) -> Self {
        Self::Mlt { bytes, times: TileTimes { modified_unix_ms: None, expires_unix_ms: None } }
    }

    #[must_use]
    pub const fn encoded_image(bytes: &'a [u8]) -> Self {
        Self::EncodedImage { bytes, times: TileTimes { modified_unix_ms: None, expires_unix_ms: None } }
    }

    #[must_use]
    pub const fn empty() -> Self {
        Self::Empty { times: TileTimes { modified_unix_ms: None, expires_unix_ms: None } }
    }

    #[must_use]
    pub const fn error(message: &'a str, retrying: bool) -> Self {
        Self::Error { message, retrying }
    }

    #[must_use]
    fn to_raw(self) -> sys::mln_plugin_tile_response {
        let size = size_of::<sys::mln_plugin_tile_response>() as u32;
        match self {
            Self::GeoJson { json, times } => sys::mln_plugin_tile_response {
                size,
                kind: sys::MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
                data: sys::mln_plugin_tile_response_data {
                    geojson: sys::mln_plugin_tile_json {
                        json: sys::mln_buffer_view::from_str(json),
                        times: times.to_raw(),
                    },
                },
            },
            Self::Mvt { bytes, times } => sys::mln_plugin_tile_response {
                size,
                kind: sys::MLN_PLUGIN_TILE_RESPONSE_MVT,
                data: sys::mln_plugin_tile_response_data {
                    mvt: sys::mln_plugin_tile_bytes {
                        bytes: sys::mln_buffer_view::from_bytes(bytes),
                        times: times.to_raw(),
                    },
                },
            },
            Self::Mlt { bytes, times } => sys::mln_plugin_tile_response {
                size,
                kind: sys::MLN_PLUGIN_TILE_RESPONSE_MLT,
                data: sys::mln_plugin_tile_response_data {
                    mlt: sys::mln_plugin_tile_bytes {
                        bytes: sys::mln_buffer_view::from_bytes(bytes),
                        times: times.to_raw(),
                    },
                },
            },
            Self::EncodedImage { bytes, times } => sys::mln_plugin_tile_response {
                size,
                kind: sys::MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE,
                data: sys::mln_plugin_tile_response_data {
                    encoded_image: sys::mln_plugin_tile_bytes {
                        bytes: sys::mln_buffer_view::from_bytes(bytes),
                        times: times.to_raw(),
                    },
                },
            },
            Self::Empty { times } => sys::mln_plugin_tile_response {
                size,
                kind: sys::MLN_PLUGIN_TILE_RESPONSE_EMPTY,
                data: sys::mln_plugin_tile_response_data { empty: times.to_raw() },
            },
            Self::Missing => sys::mln_plugin_tile_response {
                size,
                kind: sys::MLN_PLUGIN_TILE_RESPONSE_MISSING,
                // SAFETY: all-zero union is valid for the empty MISSING variant.
                data: unsafe { core::mem::zeroed() },
            },
            Self::Error { message, retrying } => sys::mln_plugin_tile_response {
                size,
                kind: sys::MLN_PLUGIN_TILE_RESPONSE_ERROR,
                data: sys::mln_plugin_tile_response_data {
                    error: sys::mln_plugin_tile_error { message: sys::mln_buffer_view::from_str(message), retrying },
                },
            },
        }
    }
}

/// Metadata for a tile fetch requested by the map.
#[derive(Clone, Copy, Debug)]
pub struct TileFetchInfo<'a> {
    pub source_id: &'a str,
    pub options_json: &'a str,
    pub tile_id: CanonicalTileId,
    pub necessity: TileNecessity,
}

/// Metadata for a tile fetch cancelled by the map.
#[derive(Clone, Copy, Debug)]
pub struct TileCancelInfo<'a> {
    pub source_id: &'a str,
    pub options_json: &'a str,
    pub tile_id: CanonicalTileId,
}

// ---------------------------------------------------------------------------
// Owned async TileRequest handle
// ---------------------------------------------------------------------------

/// Owned handle representing a pending asynchronous tile fetch (`mln_tile_request`).
///
/// May be answered synchronously inside [`SourcePlugin::fetch_tile`] or moved
/// to any worker thread and answered later. Dropping a `TileRequest` without
/// answering it releases the handle via `mln_tile_request_release`, failing
/// the tile load.
#[derive(Debug)]
pub struct TileRequest {
    raw: sys::mln_tile_request,
}

impl TileRequest {
    /// Wraps a raw owned `mln_tile_request` handle.
    ///
    /// # Safety
    /// `raw` must be a valid owned `mln_tile_request` handle (or `MLN_HANDLE_NULL`).
    #[must_use]
    pub const unsafe fn from_raw(raw: sys::mln_tile_request) -> Self {
        Self { raw }
    }

    /// Transfers ownership of the underlying `mln_tile_request` handle to the caller.
    #[must_use]
    pub fn into_raw(mut self) -> sys::mln_tile_request {
        self.take_raw()
    }

    fn take_raw(&mut self) -> sys::mln_tile_request {
        core::mem::replace(&mut self.raw, sys::MLN_HANDLE_NULL)
    }

    /// Answers this tile request with `response`, unconditionally consuming the handle.
    pub fn deliver(mut self, response: TileResponse<'_>) -> Result<()> {
        let raw = self.take_raw();
        let raw_response = response.to_raw();
        let mut diag = new_diagnostic();
        // SAFETY: `raw` is consumed unconditionally (`consumes=always`), and
        // `raw_response` (borrowing from `response`) stays valid for the call.
        let status = unsafe { sys::mln_tile_request_deliver(raw, &raw const raw_response, &raw mut diag) };
        check_diagnostic(status, &diag)
    }
}

impl Drop for TileRequest {
    fn drop(&mut self) {
        if self.raw != sys::MLN_HANDLE_NULL {
            // SAFETY: Unanswered owned `mln_tile_request` handle.
            unsafe { sys::mln_tile_request_release(self.raw) };
        }
    }
}

// ---------------------------------------------------------------------------
// SourcePlugin trait
// ---------------------------------------------------------------------------

/// Custom asynchronous style source type implemented over `plugin_source.h`.
///
/// The registered value is owned by the host and dropped automatically (via
/// `release_user_data`) once the builder (if unbuilt) or every registry,
/// runtime, source, and pending request using this source type has been
/// released.
pub trait SourcePlugin: Send + Sync + 'static {
    /// Returns the source type's name, kind, and default tiling options.
    fn options(&self) -> SourceTypeOptions<'_>;

    /// Optional delivery queue on which `fetch_tile`, `cancel_tile`, and `Drop`
    /// run. Returning `None` invokes callbacks directly on a library thread.
    fn delivery_queue(&self) -> Option<sys::mln_delivery_queue> {
        None
    }

    /// Called when the map needs a tile.
    ///
    /// Answer `request` immediately or move it to another thread to answer
    /// asynchronously. Dropping `request` unanswered fails the tile load.
    fn fetch_tile(&self, info: TileFetchInfo<'_>, request: TileRequest);

    /// Called when the map no longer needs a previously requested tile.
    fn cancel_tile(&self, _info: TileCancelInfo<'_>) {}
}

// ---------------------------------------------------------------------------
// Map-level invalidation helpers
// ---------------------------------------------------------------------------

/// Makes a plugin source ask for `tile_id` again when the map needs it.
pub fn invalidate_source_tile(map: sys::mln_map, source_id: &str, tile_id: CanonicalTileId) -> Result<()> {
    // SAFETY: Null completion pointer is explicitly supported by the C API.
    unsafe { invalidate_source_tile_with_completion(map, source_id, tile_id, None) }
}

/// Makes a plugin source ask for `tile_id` again, reporting completion through `completion`.
///
/// # Safety
/// Any pointers inside `completion` must satisfy the `mln_completion` C ABI contract.
pub unsafe fn invalidate_source_tile_with_completion(
    map: sys::mln_map,
    source_id: &str,
    tile_id: CanonicalTileId,
    completion: Option<&sys::mln_completion>,
) -> Result<()> {
    let comp_ptr = completion.map_or(core::ptr::null(), core::ptr::from_ref);
    let mut diag = new_diagnostic();
    // SAFETY: Caller upholds `completion` contract; `source_id` and `diag` live through the call.
    let status = unsafe {
        sys::mln_map_invalidate_source_tile(
            map,
            sys::mln_buffer_view::from_str(source_id),
            tile_id.into(),
            comp_ptr,
            &raw mut diag,
        )
    };
    check_diagnostic(status, &diag)
}

/// Makes a plugin source ask again for tiles intersecting `bounds` that the map still needs.
pub fn invalidate_source_region(map: sys::mln_map, source_id: &str, bounds: LatLngBounds) -> Result<()> {
    // SAFETY: Null completion pointer is explicitly supported by the C API.
    unsafe { invalidate_source_region_with_completion(map, source_id, bounds, None) }
}

/// Makes a plugin source ask again for tiles intersecting `bounds`, reporting
/// completion through `completion`.
///
/// # Safety
/// Any pointers inside `completion` must satisfy the `mln_completion` C ABI contract.
pub unsafe fn invalidate_source_region_with_completion(
    map: sys::mln_map,
    source_id: &str,
    bounds: LatLngBounds,
    completion: Option<&sys::mln_completion>,
) -> Result<()> {
    let comp_ptr = completion.map_or(core::ptr::null(), core::ptr::from_ref);
    let mut diag = new_diagnostic();
    // SAFETY: Caller upholds `completion` contract; `source_id` and `diag` live through the call.
    let status = unsafe {
        sys::mln_map_invalidate_source_region(
            map,
            sys::mln_buffer_view::from_str(source_id),
            bounds.into(),
            comp_ptr,
            &raw mut diag,
        )
    };
    check_diagnostic(status, &diag)
}

/// Clears all live and cached tiles of a plugin source so they load anew.
pub fn clear_source_tiles(map: sys::mln_map, source_id: &str) -> Result<()> {
    // SAFETY: Null completion pointer is explicitly supported by the C API.
    unsafe { clear_source_tiles_with_completion(map, source_id, None) }
}

/// Clears all live and cached tiles of a plugin source, reporting completion
/// through `completion`.
///
/// # Safety
/// Any pointers inside `completion` must satisfy the `mln_completion` C ABI contract.
pub unsafe fn clear_source_tiles_with_completion(
    map: sys::mln_map,
    source_id: &str,
    completion: Option<&sys::mln_completion>,
) -> Result<()> {
    let comp_ptr = completion.map_or(core::ptr::null(), core::ptr::from_ref);
    let mut diag = new_diagnostic();
    // SAFETY: Caller upholds `completion` contract; `source_id` and `diag` live through the call.
    let status = unsafe {
        sys::mln_map_clear_source_tiles(map, sys::mln_buffer_view::from_str(source_id), comp_ptr, &raw mut diag)
    };
    check_diagnostic(status, &diag)
}

// ---------------------------------------------------------------------------
// Registration & FFI trampolines
// ---------------------------------------------------------------------------

pub(crate) fn register_source_type<P: SourcePlugin>(builder: sys::mln_registry_builder, plugin: P) -> Result<()> {
    let plugin_ptr = Box::into_raw(Box::new(plugin));
    // SAFETY: `plugin_ptr` stays valid and immovable until either error cleanup below
    // or `trampoline_release_source` after the host finishes using it.
    let (raw_options, queue) = {
        let plugin_ref = unsafe { &*plugin_ptr };
        (plugin_ref.options().to_raw(), plugin_ref.delivery_queue().unwrap_or(sys::MLN_HANDLE_NULL))
    };

    let handler = sys::mln_plugin_source_handler {
        size: size_of::<sys::mln_plugin_source_handler>() as u32,
        fetch_tile: Some(trampoline_fetch_tile::<P>),
        cancel_tile: Some(trampoline_cancel_tile::<P>),
        user_data: plugin_ptr.cast::<c_void>(),
        release_user_data: Some(trampoline_release_source::<P>),
        queue,
    };

    let mut diag = new_diagnostic();
    // SAFETY: `raw_options` (possibly borrowing from `*plugin_ptr`), `handler`, and `diag` live through this call.
    let status = unsafe {
        sys::mln_registry_builder_register_source_type(
            builder,
            &raw const raw_options,
            &raw const handler,
            &raw mut diag,
        )
    };
    if status != sys::MLN_STATUS_OK {
        // On error the host never calls `release_user_data` and the caller retains ownership.
        // SAFETY: `plugin_ptr` was created above and not retained by the host.
        drop(unsafe { Box::from_raw(plugin_ptr) });
        return check_diagnostic(status, &diag);
    }
    Ok(())
}

unsafe extern "C" fn trampoline_fetch_tile<P: SourcePlugin>(
    user_data: *mut c_void,
    info: *const sys::mln_plugin_tile_fetch_info,
    request: sys::mln_tile_request,
) {
    // Wrap `request` immediately so any early return or panic still releases it.
    let request = TileRequest { raw: request };
    if user_data.is_null() || info.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` is kept alive by the host until `trampoline_release_source` runs;
        // `info` and its buffer views stay valid for this callback.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let raw = unsafe { &*info };
        let fetch_info = TileFetchInfo {
            source_id: buffer_view_to_str(raw.source_id),
            options_json: buffer_view_to_str(raw.options_json),
            tile_id: raw.tile_id.into(),
            necessity: TileNecessity::from_raw(raw.necessity),
        };
        plugin.fetch_tile(fetch_info, request);
    }));
}

unsafe extern "C" fn trampoline_cancel_tile<P: SourcePlugin>(
    user_data: *mut c_void,
    info: *const sys::mln_plugin_tile_cancel_info,
) {
    if user_data.is_null() || info.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` is alive until `trampoline_release_source`; `info` lives for this call.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let raw = unsafe { &*info };
        let cancel_info = TileCancelInfo {
            source_id: buffer_view_to_str(raw.source_id),
            options_json: buffer_view_to_str(raw.options_json),
            tile_id: raw.tile_id.into(),
        };
        plugin.cancel_tile(cancel_info);
    }));
}

unsafe extern "C" fn trampoline_release_source<P: SourcePlugin>(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` was created by `Box::into_raw` in `register_source_type`
        // and the host calls `release_user_data` once after the last callback.
        drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
    }));
}

fn buffer_view_to_str<'a>(view: sys::mln_buffer_view) -> &'a str {
    if view.data.is_null() || view.size == 0 {
        return "";
    }
    // SAFETY: Caller guarantees the borrowed `mln_buffer_view` stays valid for `'a`.
    let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
    core::str::from_utf8(bytes).unwrap_or("")
}
