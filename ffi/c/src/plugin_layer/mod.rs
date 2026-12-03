//! `plugin_layer.h`: native plugin ABI for custom style layer types, shader
//! programs, tile-worker geometry layout, GPU draw submission, and hit-testing.

use core::ptr::NonNull;
use std::sync::LazyLock;

use mln_engine::MapMode;
use mln_engine::tile::{OverscaledTileID, UnwrappedTileID};
use mln_gfx::projection_variant::ProjectionVariant;
use mln_style::color::Color;
use mln_style::layer::SourceKind;
use mln_style::tile_id::CanonicalTileID;
use mln_style::time::Instant;
use mln_style::types::TranslateAnchorType;

use crate::error::Error;
use crate::generated::types::{
    MLN_MAP_MODE_CONTINUOUS, MLN_MAP_MODE_STATIC, MLN_MAP_MODE_TILE, MLN_PLUGIN_ALIGNMENT_MAP,
    MLN_PLUGIN_ALIGNMENT_VIEWPORT, MLN_PLUGIN_LAYER_INPUT_FRAME, MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES,
    MLN_PLUGIN_LAYER_INPUT_RASTER_DEM_TILES, MLN_PLUGIN_LAYER_INPUT_RASTER_TILES, MLN_PLUGIN_LAYER_INPUT_SOURCE_TILES,
    MLN_PLUGIN_LAYER_INPUT_VIEWPORT_TILES, MLN_PLUGIN_PROJECTION_VARIANT_GLOBE,
    MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING, MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR,
    MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING, MLN_STATUS_OK, mln_map_mode, mln_plugin_alignment,
    mln_plugin_color, mln_plugin_layer_input, mln_plugin_projection_variant, mln_status, mln_tile_id,
};

pub(crate) mod context;
pub(crate) mod layer;
pub(crate) mod program;
pub(crate) mod query;
pub(crate) mod resources;

/// Process-wide reference instant used to convert `mln_style::time::Instant`
/// into signed nanosecond offsets across the C ABI.
static TIME_ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Converts `instant` to signed nanoseconds relative to [`TIME_ORIGIN`].
///
/// Uses two-way `checked_duration_since` so held-clock instants earlier than
/// [`TIME_ORIGIN`] produce accurate negative values instead of clamping or
/// underflowing.
pub(crate) fn instant_to_ns(instant: Instant) -> i64 {
    let origin = *TIME_ORIGIN;
    if let Some(after) = instant.checked_duration_since(origin) {
        i64::try_from(after.as_nanos()).unwrap_or(i64::MAX)
    } else if let Some(before) = origin.checked_duration_since(instant) {
        let nanos = i64::try_from(before.as_nanos()).unwrap_or(i64::MAX);
        nanos.saturating_neg()
    } else {
        0
    }
}

/// Runs a fallible plugin host-call body that returns `mln_status` (without an
/// `mln_diagnostic`), catching panics so unwinding never crosses FFI.
pub(crate) fn status_call(body: impl FnOnce() -> Result<(), Error>) -> mln_status {
    match crate::export::catch(body) {
        Ok(()) => MLN_STATUS_OK,
        Err(err) => err.status(),
    }
}

/// Runs a plugin host-call body that returns a value, falling back to `default`
/// and logging if a panic occurs.
pub(crate) fn value_call<T>(default: T, body: impl FnOnce() -> T) -> T {
    let mut out = default;
    crate::export::catch_and_log(|| {
        out = body();
    });
    out
}

/// Borrows the `T` behind a host call's pointer argument, failing with
/// `message` when it's null.
///
/// # Safety
///
/// `ptr` is null or points to a `T` that lives and isn't mutated for `'a`.
pub(crate) unsafe fn arg<'a, T>(ptr: *const impl Sized, message: &'static str) -> Result<&'a T, Error> {
    // SAFETY: the caller's contract.
    unsafe { ptr.cast::<T>().as_ref() }.ok_or_else(|| Error::invalid_argument(message))
}

/// Mutably borrows the `T` behind a host call's pointer argument, failing
/// with `message` when it's null.
///
/// # Safety
///
/// `ptr` is null or points to a `T` that lives and isn't otherwise accessed
/// for `'a`.
pub(crate) unsafe fn arg_mut<'a, T>(ptr: *mut impl Sized, message: &'static str) -> Result<&'a mut T, Error> {
    // SAFETY: the caller's contract.
    unsafe { ptr.cast::<T>().as_mut() }.ok_or_else(|| Error::invalid_argument(message))
}

/// Checks a host call's out-parameter, failing with `message` when it's null,
/// so the call can write its result once it has one.
///
/// # Safety
///
/// `ptr` is null or valid to write a `T` to until the host call returns.
pub(crate) unsafe fn out<T>(ptr: *mut T, message: &'static str) -> Result<Out<T>, Error> {
    NonNull::new(ptr).map(Out).ok_or_else(|| Error::invalid_argument(message))
}

/// A host call's out-parameter that [`out`] checked. It holds the caller's
/// pointer rather than a reference, so inputs that overlap it stay readable
/// until the call writes its result.
pub(crate) struct Out<T>(NonNull<T>);

impl<T> Out<T> {
    pub(crate) fn write(self, value: T) {
        // SAFETY: `out`'s contract.
        unsafe { self.0.as_ptr().write(value) }
    }
}

/// Converts a C `mln_tile_id` into an [`OverscaledTileID`].
pub(crate) fn overscaled_tile_id(id: mln_tile_id) -> Result<OverscaledTileID, Error> {
    let overscaled_z =
        u8::try_from(id.overscaled_z).map_err(|_| Error::invalid_argument("tile_id.overscaled_z out of range"))?;
    let wrap = i16::try_from(id.wrap).map_err(|_| Error::invalid_argument("tile_id.wrap out of range"))?;
    let canonical_z =
        u8::try_from(id.canonical_z).map_err(|_| Error::invalid_argument("tile_id.canonical_z out of range"))?;
    Ok(OverscaledTileID::new(overscaled_z, wrap, CanonicalTileID::new(canonical_z, id.canonical_x, id.canonical_y)))
}

/// Converts a C `mln_tile_id` into an [`UnwrappedTileID`].
pub(crate) fn unwrapped_tile_id(id: mln_tile_id) -> Result<UnwrappedTileID, Error> {
    let wrap = i16::try_from(id.wrap).map_err(|_| Error::invalid_argument("tile_id.wrap out of range"))?;
    let canonical_z =
        u8::try_from(id.canonical_z).map_err(|_| Error::invalid_argument("tile_id.canonical_z out of range"))?;
    Ok(UnwrappedTileID::with_wrap(wrap, CanonicalTileID::new(canonical_z, id.canonical_x, id.canonical_y)))
}

/// Converts an [`OverscaledTileID`] into a C `mln_tile_id`.
pub(crate) fn from_overscaled_tile_id(id: OverscaledTileID) -> mln_tile_id {
    mln_tile_id {
        overscaled_z: u32::from(id.overscaled_z),
        wrap: i32::from(id.wrap),
        canonical_z: u32::from(id.canonical.z),
        canonical_x: id.canonical.x,
        canonical_y: id.canonical.y,
    }
}

/// Converts an [`UnwrappedTileID`] into a C `mln_tile_id`.
pub(crate) fn from_unwrapped_tile_id(id: UnwrappedTileID) -> mln_tile_id {
    mln_tile_id {
        overscaled_z: u32::from(id.canonical.z),
        wrap: i32::from(id.wrap),
        canonical_z: u32::from(id.canonical.z),
        canonical_x: id.canonical.x,
        canonical_y: id.canonical.y,
    }
}

pub(crate) fn from_color(color: Color) -> mln_plugin_color {
    let [r, g, b, a] = color.straight_rgba();
    mln_plugin_color { r, g, b, a }
}

pub(crate) fn to_color(color: mln_plugin_color) -> Color {
    Color::rgba(color.r, color.g, color.b, color.a)
}

pub(crate) fn to_layer_input(input: mln_plugin_layer_input) -> Result<(SourceKind, bool), Error> {
    match input {
        MLN_PLUGIN_LAYER_INPUT_FRAME => Ok((SourceKind::None, false)),
        MLN_PLUGIN_LAYER_INPUT_VIEWPORT_TILES => Ok((SourceKind::None, true)),
        MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES => Ok((SourceKind::Geometry, false)),
        MLN_PLUGIN_LAYER_INPUT_RASTER_TILES => Ok((SourceKind::Raster, false)),
        MLN_PLUGIN_LAYER_INPUT_RASTER_DEM_TILES => Ok((SourceKind::RasterDem, false)),
        MLN_PLUGIN_LAYER_INPUT_SOURCE_TILES => Ok((SourceKind::Any, false)),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_layer_input {input}"))),
    }
}

pub(crate) fn from_projection_variant(variant: ProjectionVariant) -> mln_plugin_projection_variant {
    match variant {
        ProjectionVariant::Mercator => MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR,
        ProjectionVariant::Globe => MLN_PLUGIN_PROJECTION_VARIANT_GLOBE,
        ProjectionVariant::Terrain => MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING,
        ProjectionVariant::GlobeTerrain => MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING,
    }
}

pub(crate) fn to_projection_variant(variant: mln_plugin_projection_variant) -> Result<ProjectionVariant, Error> {
    match variant {
        MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR => Ok(ProjectionVariant::Mercator),
        MLN_PLUGIN_PROJECTION_VARIANT_GLOBE => Ok(ProjectionVariant::Globe),
        MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING => Ok(ProjectionVariant::Terrain),
        MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING => Ok(ProjectionVariant::GlobeTerrain),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_projection_variant {variant}"))),
    }
}

pub(crate) fn to_translate_anchor(alignment: mln_plugin_alignment) -> Result<TranslateAnchorType, Error> {
    match alignment {
        MLN_PLUGIN_ALIGNMENT_MAP => Ok(TranslateAnchorType::Map),
        MLN_PLUGIN_ALIGNMENT_VIEWPORT => Ok(TranslateAnchorType::Viewport),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_alignment {alignment}"))),
    }
}

pub(crate) fn from_map_mode(mode: MapMode) -> mln_map_mode {
    match mode {
        MapMode::Continuous => MLN_MAP_MODE_CONTINUOUS,
        MapMode::Static => MLN_MAP_MODE_STATIC,
        MapMode::Tile => MLN_MAP_MODE_TILE,
    }
}

/// `mln_plugin_color_to_premultiplied()`.
///
/// # Safety
///
/// `out_rgba` is null or points to 4 writable floats.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_color_to_premultiplied(color: mln_plugin_color, out_rgba: *mut f32) {
    crate::export::catch_and_log(|| {
        if out_rgba.is_null() {
            return;
        }
        let premul = to_color(color).to_premultiplied();
        // SAFETY: non-null and the caller's contract guarantees 4 writable floats.
        unsafe { core::ptr::copy_nonoverlapping(premul.as_ptr(), out_rgba, 4) };
    });
}
