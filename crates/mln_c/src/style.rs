//! `style.h`: the sources, layers, images, light, global state and
//! transitions of a map's style.

use core::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use ::mln_runtime::{Applied, Completion, GeoJsonSourceOptions, HeldSourceError, LayerInfo, SourceInfo};
use geojson::GeoJson;
use mln_style::bitmap::PremultipliedImage;
use mln_style::expression::Functions;
use mln_style::geo::{LatLng, LatLngBounds};
use mln_style::image::{ImageContent, StyleImage, TextFit};
use mln_style::range::Range;
use mln_style::size::Size;
use mln_style::source::{SourceData, StyleSourceType};
use mln_style::sources::{GeoJsonSourceType, ImageSourceType, RasterDemSourceType, RasterSourceType, VectorSourceType};
use mln_style::tile_id::CanonicalTileID;
use mln_style::tileset::{RasterEncoding, Scheme, VectorEncoding};
use mln_style::{Source, TransitionOptions, constants};

use crate::buffer::LentText;
use crate::callback::{Registration, UserData};
use crate::completion::{self, CompletionValue, PendingCompletion};
use crate::custom_source::{
    CustomGeometrySourceOptions, CustomGeometrySourceType, CustomSourceHandle, CustomVectorSourceOptions,
    CustomVectorSourceType, CustomVectorTileData, TileDataFormat, TileFunction, TileFunctions, TileOptions,
};
use crate::error::Error;
use crate::generated::types::{
    MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_BUFFER, MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_CLIP,
    MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_MAX_ZOOM, MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_MIN_ZOOM,
    MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_TILE_SIZE, MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_TOLERANCE,
    MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_WRAP, MLN_CUSTOM_VECTOR_SOURCE_OPTION_MAX_ZOOM,
    MLN_CUSTOM_VECTOR_SOURCE_OPTION_MIN_ZOOM, MLN_GEO_JSON_SOURCE_OPTION_BUFFER, MLN_GEO_JSON_SOURCE_OPTION_CLUSTER,
    MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MAX_ZOOM, MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MIN_POINTS,
    MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_RADIUS, MLN_GEO_JSON_SOURCE_OPTION_LINE_METRICS,
    MLN_GEO_JSON_SOURCE_OPTION_MAX_ZOOM, MLN_GEO_JSON_SOURCE_OPTION_MIN_ZOOM, MLN_GEO_JSON_SOURCE_OPTION_TOLERANCE,
    MLN_STYLE_IMAGE_INFO_CONTENT, MLN_STYLE_IMAGE_INFO_TEXT_FIT_HEIGHT, MLN_STYLE_IMAGE_INFO_TEXT_FIT_WIDTH,
    MLN_STYLE_IMAGE_OPTION_CONTENT, MLN_STYLE_IMAGE_OPTION_KEEP_UNUSED, MLN_STYLE_IMAGE_OPTION_PIXEL_RATIO,
    MLN_STYLE_IMAGE_OPTION_SDF, MLN_STYLE_IMAGE_OPTION_STRETCH_X, MLN_STYLE_IMAGE_OPTION_STRETCH_Y,
    MLN_STYLE_IMAGE_OPTION_TEXT_FIT_HEIGHT, MLN_STYLE_IMAGE_OPTION_TEXT_FIT_WIDTH,
    MLN_STYLE_IMAGE_TEXT_FIT_PROPORTIONAL, MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_ONLY,
    MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_OR_SHRINK, MLN_STYLE_LAYER_VISIBILITY_NONE, MLN_STYLE_LAYER_VISIBILITY_VISIBLE,
    MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX, MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM, MLN_STYLE_SOURCE_INFO_BOUNDS,
    MLN_STYLE_SOURCE_INFO_GEO_JSON, MLN_STYLE_SOURCE_INFO_RASTER_ENCODING, MLN_STYLE_SOURCE_INFO_TILE_JSON,
    MLN_STYLE_SOURCE_INFO_TILE_SIZE, MLN_STYLE_SOURCE_INFO_VECTOR_ENCODING, MLN_STYLE_SOURCE_TYPE_CUSTOM_GEOMETRY,
    MLN_STYLE_SOURCE_TYPE_CUSTOM_VECTOR, MLN_STYLE_SOURCE_TYPE_GEO_JSON, MLN_STYLE_SOURCE_TYPE_IMAGE,
    MLN_STYLE_SOURCE_TYPE_RASTER, MLN_STYLE_SOURCE_TYPE_RASTER_DEM, MLN_STYLE_SOURCE_TYPE_VECTOR,
    MLN_STYLE_TILE_SCHEME_TMS, MLN_STYLE_TILE_SCHEME_XYZ, MLN_STYLE_TRANSITION_OPTION_DELAY,
    MLN_STYLE_TRANSITION_OPTION_DURATION, MLN_STYLE_TRANSITION_OPTION_EASING,
    MLN_STYLE_TRANSITION_OPTION_ENABLE_PLACEMENT_TRANSITIONS, MLN_STYLE_VECTOR_TILE_ENCODING_MLT,
    MLN_STYLE_VECTOR_TILE_ENCODING_MVT, mln_buffer_view, mln_canonical_tile_id, mln_completion,
    mln_custom_geometry_source_options, mln_custom_vector_source_options, mln_diagnostic, mln_geo_json_source_options,
    mln_image_content, mln_image_stretch, mln_lat_lng, mln_lat_lng_bounds, mln_map, mln_premultiplied_rgba8_image,
    mln_status, mln_style_image_info, mln_style_image_options, mln_style_image_text_fit, mln_style_layer_info,
    mln_style_source_info, mln_style_source_tile_info, mln_style_source_type, mln_style_transition_options,
    mln_style_vector_tile_encoding, mln_unit_bezier,
};
use crate::map::{self, command, query};
use crate::{abi, buffer, geo, parse_thread};

abi::versioned!(
    mln_geo_json_source_options,
    mln_custom_geometry_source_options,
    mln_custom_vector_source_options,
    mln_premultiplied_rgba8_image,
    mln_style_image_options,
    mln_style_transition_options,
);

// MARK: - Inputs

/// The text of a view that must hold at least one byte, as IDs, URLs and
/// JSON must.
///
/// # Safety
///
/// As for [`buffer::text`].
pub(crate) unsafe fn required_text(view: mln_buffer_view, name: &str) -> Result<String, Error> {
    if view.size == 0 {
        return Err(Error::invalid_argument(format!("{name} must not be empty")));
    }
    // SAFETY: the caller's contract.
    unsafe { buffer::text(view, name) }.map(str::to_owned)
}

/// The text of a view that may be empty, as `None` when it is.
///
/// # Safety
///
/// As for [`buffer::text`].
pub(crate) unsafe fn optional_text(view: mln_buffer_view, name: &str) -> Result<Option<String>, Error> {
    // SAFETY: the caller's contract.
    let text = unsafe { buffer::text(view, name) }?;
    Ok(Some(text).filter(|text| !text.is_empty()).map(str::to_owned))
}

/// Fails a command in its place among the map's commands: the call
/// succeeds, and the completion reports `error` once the commands sent
/// before it have run. For inputs that the headers say a command, rather
/// than its call, refuses.
///
/// # Safety
///
/// `completion` is null or valid for the header's use of it.
unsafe fn fail_in_order(map: mln_map, completion: *const mln_completion, error: Error) -> Result<(), Error> {
    let object = map::resolve(map)?;
    // SAFETY: the caller's contract.
    let pending = unsafe { PendingCompletion::optional(completion) }?;
    let sent = object.map.with_core(|_| ())?;
    let handle = object.map.clone();
    completion::forward(sent, pending.map(PendingCompletion::accept), move |_| {
        (Err::<(), _>(error), map::snapshot_generations(&handle))
    });
    Ok(())
}

/// Sends a command whose input `checked` holds, or fails it in order as
/// [`fail_in_order`] does.
///
/// # Safety
///
/// `completion` is null or valid for the header's use of it.
unsafe fn command_with<T>(
    map: mln_map,
    completion: *const mln_completion,
    checked: Result<T, Error>,
    send: impl FnOnce(&::mln_runtime::Map, T) -> Result<::mln_runtime::Completion<Applied>, mln_style::error::Error>,
) -> Result<(), Error> {
    match checked {
        // SAFETY: the caller's contract.
        Ok(value) => unsafe { command(map, completion, |map| send(map, value)) },
        // SAFETY: the caller's contract.
        Err(error) => unsafe { fail_in_order(map, completion, error) },
    }
}

/// A tile ID within its zoom level, checked in the command.
fn tile_id(tile: mln_canonical_tile_id) -> Result<CanonicalTileID, Error> {
    let z = u8::try_from(tile.z).ok().filter(|z| *z <= 32);
    match z {
        Some(z) if u64::from(tile.x) < 1u64 << z && u64::from(tile.y) < 1u64 << z => {
            Ok(CanonicalTileID::new(z, tile.x, tile.y))
        }
        _ => Err(Error::invalid_argument("tile_id must be a tile within zoom bounds, with z at most 32")),
    }
}

/// Bounds whose corners are on the globe, southwest of each other, checked
/// in the command.
fn bounds(bounds: mln_lat_lng_bounds) -> Result<LatLngBounds, Error> {
    let southwest = geo::lat_lng(bounds.southwest)?;
    let northeast = geo::lat_lng(bounds.northeast)?;
    if southwest.latitude() > northeast.latitude() || southwest.longitude() > northeast.longitude() {
        return Err(Error::invalid_argument("bounds southwest must be less than or equal to northeast"));
    }
    Ok(LatLngBounds::hull(southwest, northeast))
}

/// A copy of a caller's image, with its rows packed.
///
/// # Safety
///
/// `image` is null or points to a readable image of the size it declares,
/// whose `pixels` hold `byte_length` readable bytes.
unsafe fn image(image: *const mln_premultiplied_rgba8_image) -> Result<PremultipliedImage, Error> {
    if image.is_null() {
        return Err(Error::invalid_argument("image must not be null"));
    }
    // SAFETY: the caller's contract.
    let image = unsafe { abi::read_sized(image) }?;
    if image.width == 0 || image.height == 0 {
        return Err(Error::invalid_argument("image dimensions must be positive"));
    }
    let row = usize::try_from(image.width).ok().and_then(|width| width.checked_mul(4));
    let Some(row) = row.filter(|row| u32::try_from(*row).is_ok()) else {
        return Err(Error::invalid_argument("image row byte length overflows"));
    };
    let stride = image.stride as usize;
    if stride < row {
        return Err(Error::invalid_argument("image stride must be at least width * 4"));
    }
    if image.pixels.is_null() {
        return Err(Error::invalid_argument("image pixels must not be null"));
    }
    let required = (image.height as usize - 1).checked_mul(stride).and_then(|rows| rows.checked_add(row));
    if required.is_none_or(|required| image.byte_length < required) {
        return Err(Error::invalid_argument("image byte_length is too small"));
    }
    // SAFETY: non-null, and `byte_length` readable bytes by the caller's
    // contract.
    let pixels = unsafe { core::slice::from_raw_parts(image.pixels, image.byte_length) };
    let mut packed = Vec::with_capacity(row * image.height as usize);
    for line in pixels.chunks(stride).take(image.height as usize) {
        packed.extend_from_slice(&line[..row]);
    }
    Ok(PremultipliedImage::from_vec(Size::new(image.width, image.height), packed))
}

/// The four corners of an image source, clockwise from the top left.
///
/// # Safety
///
/// `coordinates` is null or points to `count` readable coordinates.
unsafe fn corners(coordinates: *const mln_lat_lng, count: usize) -> Result<[LatLng; 4], Error> {
    if count != 4 {
        return Err(Error::invalid_argument("image source coordinate_count must be 4"));
    }
    // SAFETY: the caller's contract.
    let corners = unsafe { geo::lat_lngs(coordinates, count) }?;
    let corners: [LatLng; 4] = corners.try_into().map_err(|_| Error::invalid_argument("coordinates must be 4"))?;
    if corners.iter().all(|corner| *corner == corners[0]) {
        return Err(Error::invalid_argument("image source coordinates must not all match"));
    }
    Ok(corners)
}

fn text_fit(value: mln_style_image_text_fit, name: &str) -> Result<TextFit, Error> {
    match value {
        MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_OR_SHRINK => Ok(TextFit::StretchOrShrink),
        MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_ONLY => Ok(TextFit::StretchOnly),
        MLN_STYLE_IMAGE_TEXT_FIT_PROPORTIONAL => Ok(TextFit::Proportional),
        _ => Err(Error::invalid_argument(format!("{name} is invalid"))),
    }
}

fn from_text_fit(value: Option<TextFit>) -> mln_style_image_text_fit {
    match value {
        None | Some(TextFit::StretchOrShrink) => MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_OR_SHRINK,
        Some(TextFit::StretchOnly) => MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_ONLY,
        Some(TextFit::Proportional) => MLN_STYLE_IMAGE_TEXT_FIT_PROPORTIONAL,
    }
}

/// The stretch intervals of one axis: finite, each wider than nothing, in
/// increasing order without overlap. The map divides by their summed width.
///
/// # Safety
///
/// `stretches` is null or points to `count` readable intervals.
unsafe fn stretches(stretches: *const mln_image_stretch, count: usize, name: &str) -> Result<Vec<(f32, f32)>, Error> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if stretches.is_null() {
        return Err(Error::invalid_argument(format!("{name} must not be null when its count is non-zero")));
    }
    // SAFETY: non-null, and the caller's contract.
    let stretches = unsafe { core::slice::from_raw_parts(stretches, count) };
    let mut last = f32::NEG_INFINITY;
    stretches
        .iter()
        .map(|stretch| {
            if !stretch.from.is_finite() || !stretch.to.is_finite() {
                return Err(Error::invalid_argument(format!("{name} intervals must be finite")));
            }
            if stretch.from >= stretch.to {
                return Err(Error::invalid_argument(format!("{name} intervals must have a positive width")));
            }
            if stretch.from < last {
                return Err(Error::invalid_argument(format!("{name} intervals must increase and must not overlap")));
            }
            last = stretch.to;
            Ok((stretch.from, stretch.to))
        })
        .collect()
}

/// A style image named `id` from a caller's image and options.
///
/// # Safety
///
/// `pixels` and `options` are null or valid for the header's use of them.
unsafe fn style_image(
    id: String,
    pixels: *const mln_premultiplied_rgba8_image,
    options: *const mln_style_image_options,
) -> Result<StyleImage, Error> {
    // SAFETY: the caller's contract.
    let pixels = unsafe { image(pixels) }?;
    let options = if options.is_null() {
        None
    } else {
        // SAFETY: the caller's contract.
        Some(unsafe { abi::read_sized(options) }?)
    };
    let known = MLN_STYLE_IMAGE_OPTION_PIXEL_RATIO
        | MLN_STYLE_IMAGE_OPTION_SDF
        | MLN_STYLE_IMAGE_OPTION_STRETCH_X
        | MLN_STYLE_IMAGE_OPTION_STRETCH_Y
        | MLN_STYLE_IMAGE_OPTION_CONTENT
        | MLN_STYLE_IMAGE_OPTION_TEXT_FIT_WIDTH
        | MLN_STYLE_IMAGE_OPTION_TEXT_FIT_HEIGHT
        | MLN_STYLE_IMAGE_OPTION_KEEP_UNUSED;
    let fields =
        abi::Fields::new(options.map_or(0, |options| options.fields), known, "mln_style_image_options.fields")?;
    let Some(options) = options else {
        return StyleImage::new(id, pixels, 1.0, false, Vec::new(), Vec::new(), None, None, None).map_err(Error::from);
    };
    let pixel_ratio = fields.get(MLN_STYLE_IMAGE_OPTION_PIXEL_RATIO, options.pixel_ratio).unwrap_or(1.0);
    if !pixel_ratio.is_finite() || pixel_ratio <= 0.0 {
        return Err(Error::invalid_argument("pixel_ratio must be finite and positive"));
    }
    // SAFETY: the caller's contract, for the intervals the fields name.
    let (stretch_x, stretch_y) = unsafe {
        (
            match fields.get(MLN_STYLE_IMAGE_OPTION_STRETCH_X, ()) {
                Some(()) => stretches(options.stretch_x, options.stretch_x_count, "stretch_x")?,
                None => Vec::new(),
            },
            match fields.get(MLN_STYLE_IMAGE_OPTION_STRETCH_Y, ()) {
                Some(()) => stretches(options.stretch_y, options.stretch_y_count, "stretch_y")?,
                None => Vec::new(),
            },
        )
    };
    let content = match fields.get(MLN_STYLE_IMAGE_OPTION_CONTENT, options.content) {
        None => None,
        Some(content) => {
            let insets = [content.left, content.top, content.right, content.bottom];
            if !insets.iter().all(|inset| inset.is_finite()) {
                return Err(Error::invalid_argument("content insets must be finite"));
            }
            if content.left > content.right || content.top > content.bottom {
                return Err(Error::invalid_argument("content insets must not run backwards"));
            }
            Some(ImageContent { left: content.left, top: content.top, right: content.right, bottom: content.bottom })
        }
    };
    let text_fit_width = fields
        .get(MLN_STYLE_IMAGE_OPTION_TEXT_FIT_WIDTH, options.text_fit_width)
        .map(|fit| text_fit(fit, "text_fit_width"))
        .transpose()?;
    let text_fit_height = fields
        .get(MLN_STYLE_IMAGE_OPTION_TEXT_FIT_HEIGHT, options.text_fit_height)
        .map(|fit| text_fit(fit, "text_fit_height"))
        .transpose()?;
    let sdf = fields.get(MLN_STYLE_IMAGE_OPTION_SDF, options.sdf).unwrap_or(false);
    let mut image =
        StyleImage::new(id, pixels, pixel_ratio, sdf, stretch_x, stretch_y, content, text_fit_width, text_fit_height)?;
    image.keep_unused = fields.get(MLN_STYLE_IMAGE_OPTION_KEEP_UNUSED, options.keep_unused).unwrap_or(false);
    Ok(image)
}

/// A whole zoom level from 0 to `maximum`.
fn whole_zoom(zoom: f64, maximum: u8, name: &str) -> Result<u8, Error> {
    if zoom.is_finite() && (0.0..=f64::from(maximum)).contains(&zoom) && zoom.fract() == 0.0 {
        Ok(zoom as u8)
    } else {
        Err(Error::invalid_argument(format!("{name} must be an integer within [0, {maximum}]")))
    }
}

fn zoom_range(min_zoom: Option<f64>, max_zoom: Option<f64>, maximum: u8) -> Result<Range<u8>, Error> {
    let max_zoom = max_zoom.map_or(Ok(18), |zoom| whole_zoom(zoom, maximum, "max_zoom"))?;
    let min_zoom = min_zoom.map_or(Ok(0), |zoom| whole_zoom(zoom, maximum, "min_zoom"))?;
    if min_zoom > max_zoom {
        return Err(Error::invalid_argument("min_zoom must be less than or equal to max_zoom"));
    }
    Ok(Range::new(min_zoom, max_zoom))
}

fn tolerance(tolerance: f64) -> Result<f64, Error> {
    if tolerance.is_finite() && tolerance >= 0.0 {
        Ok(tolerance)
    } else {
        Err(Error::invalid_argument("tolerance must be finite and non-negative"))
    }
}

/// A zoom level as a whole number, which saturates at the largest `u8`, so
/// that the runtime reports a level past its limit.
fn whole_zoom_level(zoom: f64, name: &str) -> Result<u8, Error> {
    if zoom.is_finite() && zoom >= 0.0 && zoom.fract() == 0.0 {
        Ok(zoom.min(f64::from(u8::MAX)) as u8)
    } else {
        Err(Error::invalid_argument(format!("{name} must be a whole zoom level")))
    }
}

/// The options of a GeoJSON source, with the defaults for the fields that
/// `options` leaves unset, or for all of them when it is null. Its cluster
/// properties are checked against `functions`.
///
/// # Safety
///
/// `options` is null or valid for the header's use of it.
unsafe fn geojson_options(
    options: *const mln_geo_json_source_options,
    functions: &Arc<Functions>,
) -> Result<GeoJsonSourceOptions, Error> {
    let mut result = GeoJsonSourceOptions::default();
    if options.is_null() {
        return Ok(result);
    }
    // SAFETY: the caller's contract.
    let options = unsafe { abi::read_sized(options) }?;
    let known = MLN_GEO_JSON_SOURCE_OPTION_MIN_ZOOM
        | MLN_GEO_JSON_SOURCE_OPTION_MAX_ZOOM
        | MLN_GEO_JSON_SOURCE_OPTION_TOLERANCE
        | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MAX_ZOOM
        | MLN_GEO_JSON_SOURCE_OPTION_BUFFER
        | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_RADIUS
        | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MIN_POINTS
        | MLN_GEO_JSON_SOURCE_OPTION_LINE_METRICS
        | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER;
    let fields = abi::Fields::new(options.fields, known, "mln_geo_json_source_options.fields")?;
    if let Some(zoom) = fields.get(MLN_GEO_JSON_SOURCE_OPTION_MAX_ZOOM, options.max_zoom) {
        result.max_zoom = whole_zoom_level(zoom, "max_zoom")?;
    }
    if let Some(zoom) = fields.get(MLN_GEO_JSON_SOURCE_OPTION_MIN_ZOOM, options.min_zoom) {
        result.min_zoom = whole_zoom_level(zoom, "min_zoom")?;
    }
    if let Some(zoom) = fields.get(MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MAX_ZOOM, options.cluster_max_zoom) {
        result.cluster_max_zoom = whole_zoom_level(zoom, "cluster_max_zoom")?;
    }
    if let Some(value) = fields.get(MLN_GEO_JSON_SOURCE_OPTION_TOLERANCE, options.tolerance) {
        result.tolerance = value;
    }
    // A width past the runtime's limit saturates, and the runtime reports it.
    if let Some(buffer) = fields.get(MLN_GEO_JSON_SOURCE_OPTION_BUFFER, options.buffer) {
        result.buffer = u16::try_from(buffer).unwrap_or(u16::MAX);
    }
    if let Some(radius) = fields.get(MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_RADIUS, options.cluster_radius) {
        result.cluster_radius = u16::try_from(radius).unwrap_or(u16::MAX);
    }
    if let Some(points) = fields.get(MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MIN_POINTS, options.cluster_min_points) {
        result.cluster_min_points = usize::try_from(points)
            .map_err(|_| Error::invalid_argument(format!("cluster_min_points must be at most {}", usize::MAX)))?;
    }
    result.line_metrics = fields.get(MLN_GEO_JSON_SOURCE_OPTION_LINE_METRICS, options.line_metrics).unwrap_or(false);
    result.cluster = fields.get(MLN_GEO_JSON_SOURCE_OPTION_CLUSTER, options.cluster).unwrap_or(false);
    // SAFETY: the caller's contract.
    let properties = unsafe { buffer::text(options.cluster_properties, "cluster_properties") }?;
    if !properties.is_empty() {
        result.cluster_properties = Some(properties.to_owned());
        // The header rejects malformed cluster properties from the call
        // itself, so they parse here first, on the parse thread.
        let (checked, functions) = (result.clone(), Arc::clone(functions));
        parse_thread::run(move || checked.check_cluster_properties(&functions))??;
    }
    Ok(result)
}

// MARK: - Results

/// One item, or none.
struct Plain<T>(Vec<T>);

impl<T: Send + 'static> CompletionValue for Plain<T> {
    type Item = T;

    fn lend<R>(&self, f: impl FnOnce(&[T]) -> R) -> R {
        f(&self.0)
    }
}

/// The header's type of sources of the type `name`, if it has one.
fn source_type(name: &str) -> Option<mln_style_source_type> {
    [
        (VectorSourceType::INFO, MLN_STYLE_SOURCE_TYPE_VECTOR),
        (RasterSourceType::INFO, MLN_STYLE_SOURCE_TYPE_RASTER),
        (RasterDemSourceType::INFO, MLN_STYLE_SOURCE_TYPE_RASTER_DEM),
        (GeoJsonSourceType::INFO, MLN_STYLE_SOURCE_TYPE_GEO_JSON),
        (ImageSourceType::INFO, MLN_STYLE_SOURCE_TYPE_IMAGE),
        (CustomGeometrySourceType::INFO, MLN_STYLE_SOURCE_TYPE_CUSTOM_GEOMETRY),
        (CustomVectorSourceType::INFO, MLN_STYLE_SOURCE_TYPE_CUSTOM_VECTOR),
    ]
    .into_iter()
    .find_map(|(info, type_)| (info.name == name).then_some(type_))
}

const fn vector_encoding(encoding: VectorEncoding) -> mln_style_vector_tile_encoding {
    match encoding {
        VectorEncoding::Mapbox => MLN_STYLE_VECTOR_TILE_ENCODING_MVT,
        VectorEncoding::MLT => MLN_STYLE_VECTOR_TILE_ENCODING_MLT,
    }
}

/// A GeoJSON source's options with every field set.
fn from_geojson_options(
    options: &GeoJsonSourceOptions,
    cluster_properties: mln_buffer_view,
) -> mln_geo_json_source_options {
    mln_geo_json_source_options {
        size: size_of::<mln_geo_json_source_options>() as u32,
        fields: MLN_GEO_JSON_SOURCE_OPTION_MIN_ZOOM
            | MLN_GEO_JSON_SOURCE_OPTION_MAX_ZOOM
            | MLN_GEO_JSON_SOURCE_OPTION_TOLERANCE
            | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MAX_ZOOM
            | MLN_GEO_JSON_SOURCE_OPTION_BUFFER
            | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_RADIUS
            | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MIN_POINTS
            | MLN_GEO_JSON_SOURCE_OPTION_LINE_METRICS
            | MLN_GEO_JSON_SOURCE_OPTION_CLUSTER,
        min_zoom: options.min_zoom.into(),
        max_zoom: options.max_zoom.into(),
        tolerance: options.tolerance,
        cluster_max_zoom: options.cluster_max_zoom.into(),
        cluster_properties,
        buffer: options.buffer.into(),
        cluster_radius: options.cluster_radius.into(),
        cluster_min_points: options.cluster_min_points as u64,
        line_metrics: options.line_metrics,
        cluster: options.cluster,
    }
}

/// A source and the text its `mln_style_source_info` lends.
struct LentSource {
    info: SourceInfo,
    type_: mln_style_source_type,
    id: LentText,
    attribution: LentText,
    url: LentText,
    tile_urls: Vec<LentText>,
    cluster_properties: LentText,
}

impl LentSource {
    /// `None` for a source of a type that the header doesn't name.
    fn new(info: SourceInfo) -> Option<Self> {
        Some(Self {
            type_: source_type(info.source_type)?,
            id: LentText::new(&info.id),
            attribution: LentText::new(info.attribution.as_deref().unwrap_or_default()),
            url: LentText::new(info.url.as_deref().unwrap_or_default()),
            tile_urls: info.tiles.iter().flat_map(|tiles| &tiles.urls).map(|url| LentText::new(url)).collect(),
            cluster_properties: LentText::new(
                info.geojson.as_ref().and_then(|geojson| geojson.cluster_properties.as_deref()).unwrap_or_default(),
            ),
            info,
        })
    }

    /// The C view, valid while `self` and `tile_urls`, the views of its
    /// tile URLs, are.
    fn item(&self, tile_urls: &[mln_buffer_view]) -> mln_style_source_info {
        let info = &self.info;
        let mut fields = 0;
        let mut tile_json = mln_style_source_tile_info {
            tile_urls: core::ptr::null(),
            tile_url_count: 0,
            min_zoom: 0.0,
            max_zoom: 0.0,
            scheme: MLN_STYLE_TILE_SCHEME_XYZ,
        };
        let mut area = mln_lat_lng_bounds {
            southwest: mln_lat_lng { latitude: 0.0, longitude: 0.0 },
            northeast: mln_lat_lng { latitude: 0.0, longitude: 0.0 },
        };
        let mut raster_encoding = MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX;
        if let Some(tiles) = &info.tiles {
            fields |= MLN_STYLE_SOURCE_INFO_TILE_JSON;
            tile_json = mln_style_source_tile_info {
                tile_urls: if tile_urls.is_empty() { core::ptr::null() } else { tile_urls.as_ptr() },
                tile_url_count: tile_urls.len(),
                min_zoom: tiles.zoom_range.min.into(),
                max_zoom: tiles.zoom_range.max.into(),
                scheme: match tiles.scheme {
                    Scheme::XYZ => MLN_STYLE_TILE_SCHEME_XYZ,
                    Scheme::TMS => MLN_STYLE_TILE_SCHEME_TMS,
                },
            };
            if let Some(bounds) = tiles.bounds {
                fields |= MLN_STYLE_SOURCE_INFO_BOUNDS;
                area = mln_lat_lng_bounds {
                    southwest: geo::from_lat_lng(bounds.southwest()),
                    northeast: geo::from_lat_lng(bounds.northeast()),
                };
            }
            // The C API has no value for a custom encoding, so it reports none.
            let c_encoding = match tiles.raster_encoding {
                Some(RasterEncoding::Mapbox) => Some(MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX),
                Some(RasterEncoding::Terrarium) => Some(MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM),
                Some(RasterEncoding::Custom { .. }) | None => None,
            };
            if let Some(encoding) = c_encoding {
                fields |= MLN_STYLE_SOURCE_INFO_RASTER_ENCODING;
                raster_encoding = encoding;
            }
        }
        if info.tile_size.is_some() {
            fields |= MLN_STYLE_SOURCE_INFO_TILE_SIZE;
        }
        if info.vector_encoding.is_some() {
            fields |= MLN_STYLE_SOURCE_INFO_VECTOR_ENCODING;
        }
        let geo_json = match &info.geojson {
            Some(geojson) => {
                fields |= MLN_STYLE_SOURCE_INFO_GEO_JSON;
                from_geojson_options(geojson, self.cluster_properties.view())
            }
            // SAFETY: zeros are valid options, which report no fields.
            None => unsafe { core::mem::zeroed() },
        };
        mln_style_source_info {
            id: self.id.view(),
            type_: self.type_,
            fields,
            is_volatile: info.is_volatile,
            attribution: self.attribution.view(),
            url: self.url.view(),
            tile_json,
            bounds: area,
            tile_size: info.tile_size.map_or(0, u32::from),
            vector_encoding: info.vector_encoding.map_or(MLN_STYLE_VECTOR_TILE_ENCODING_MVT, vector_encoding),
            raster_encoding,
            geo_json,
        }
    }
}

struct LentSources(Vec<LentSource>);

impl CompletionValue for LentSources {
    type Item = mln_style_source_info;

    fn lend<R>(&self, f: impl FnOnce(&[mln_style_source_info]) -> R) -> R {
        let urls: Vec<Vec<mln_buffer_view>> =
            self.0.iter().map(|source| source.tile_urls.iter().map(LentText::view).collect()).collect();
        let items: Vec<_> = self.0.iter().zip(&urls).map(|(source, urls)| source.item(urls)).collect();
        f(&items)
    }
}

/// A layer and the text its `mln_style_layer_info` lends.
struct LentLayer {
    info: LayerInfo,
    id: LentText,
    layer_type: LentText,
    source_id: LentText,
    source_layer: LentText,
}

impl LentLayer {
    fn new(info: LayerInfo) -> Self {
        Self {
            id: LentText::new(&info.id),
            layer_type: LentText::new(info.layer_type),
            source_id: LentText::new(info.source_id.as_deref().unwrap_or_default()),
            source_layer: LentText::new(info.source_layer.as_deref().unwrap_or_default()),
            info,
        }
    }

    fn item(&self) -> mln_style_layer_info {
        mln_style_layer_info {
            id: self.id.view(),
            type_: self.layer_type.view(),
            source_id: self.source_id.view(),
            source_layer: self.source_layer.view(),
            min_zoom: self.info.min_zoom.unwrap_or(f64::NEG_INFINITY),
            max_zoom: self.info.max_zoom.unwrap_or(f64::INFINITY),
            visibility: if self.info.visible {
                MLN_STYLE_LAYER_VISIBILITY_VISIBLE
            } else {
                MLN_STYLE_LAYER_VISIBILITY_NONE
            },
        }
    }
}

struct LentLayers(Vec<LentLayer>);

impl CompletionValue for LentLayers {
    type Item = mln_style_layer_info;

    fn lend<R>(&self, f: impl FnOnce(&[mln_style_layer_info]) -> R) -> R {
        let items: Vec<_> = self.0.iter().map(LentLayer::item).collect();
        f(&items)
    }
}

/// A style image, whose pixels and intervals its `mln_style_image_info`
/// lends.
struct LentImage {
    image: Arc<StyleImage>,
    stretch_x: Vec<mln_image_stretch>,
    stretch_y: Vec<mln_image_stretch>,
}

fn lend_stretches(stretches: &[mln_image_stretch]) -> *const mln_image_stretch {
    if stretches.is_empty() { core::ptr::null() } else { stretches.as_ptr() }
}

impl LentImage {
    fn new(image: Arc<StyleImage>) -> Self {
        let intervals = |stretches: &[(f32, f32)]| {
            stretches.iter().map(|&(from, to)| mln_image_stretch { from, to }).collect::<Vec<_>>()
        };
        Self { stretch_x: intervals(&image.stretch_x), stretch_y: intervals(&image.stretch_y), image }
    }

    fn item(&self) -> mln_style_image_info {
        let image = &self.image;
        let fields = image.content.map_or(0, |_| MLN_STYLE_IMAGE_INFO_CONTENT)
            | image.text_fit_width.map_or(0, |_| MLN_STYLE_IMAGE_INFO_TEXT_FIT_WIDTH)
            | image.text_fit_height.map_or(0, |_| MLN_STYLE_IMAGE_INFO_TEXT_FIT_HEIGHT);
        let content = image.content.unwrap_or_default();
        mln_style_image_info {
            width: image.image.size.width,
            height: image.image.size.height,
            fields,
            pixels: mln_buffer_view { data: image.image.data.as_ptr().cast(), size: image.image.data.len() },
            stretch_x: lend_stretches(&self.stretch_x),
            stretch_x_count: self.stretch_x.len(),
            stretch_y: lend_stretches(&self.stretch_y),
            stretch_y_count: self.stretch_y.len(),
            content: mln_image_content {
                left: content.left,
                top: content.top,
                right: content.right,
                bottom: content.bottom,
            },
            text_fit_width: from_text_fit(image.text_fit_width),
            text_fit_height: from_text_fit(image.text_fit_height),
            pixel_ratio: image.pixel_ratio,
            sdf: image.sdf,
            keep_unused: image.keep_unused,
        }
    }
}

struct LentImages(Option<LentImage>);

impl CompletionValue for LentImages {
    type Item = mln_style_image_info;

    fn lend<R>(&self, f: impl FnOnce(&[mln_style_image_info]) -> R) -> R {
        let items: Vec<_> = self.0.iter().map(LentImage::item).collect();
        f(&items)
    }
}

/// Text that a query may have none of.
struct OptionalText(Option<LentText>);

impl CompletionValue for OptionalText {
    type Item = mln_buffer_view;

    fn lend<R>(&self, f: impl FnOnce(&[mln_buffer_view]) -> R) -> R {
        match &self.0 {
            Some(text) => f(&[text.view()]),
            None => f(&[]),
        }
    }
}

fn optional_text_value(text: Option<&str>) -> OptionalText {
    OptionalText(text.map(LentText::new))
}

// MARK: - Global state

/// `mln_map_set_global_state_property()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_global_state_property(
    map: mln_map,
    property_name: mln_buffer_view,
    value: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (name, value) =
            unsafe { (buffer::text(property_name, "property_name")?.to_owned(), required_text(value, "value")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_global_state_property(name, value)) }
    })
}

/// `mln_map_get_global_state()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_global_state(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { query(map, completion, ::mln_runtime::Map::global_state, |json| LentText::new(&json)) }
    })
}

// MARK: - Sources

/// `mln_map_add_style_source_json()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_add_style_source_json(
    map: mln_map,
    source_id: mln_buffer_view,
    source_json: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, json) =
            unsafe { (required_text(source_id, "source_id")?, required_text(source_json, "source_json")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.add_style_source_json(id, json)) }
    })
}

/// `mln_map_remove_style_source()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_remove_style_source(
    map: mln_map,
    source_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.remove_style_source(id)) }
    })
}

/// `mln_map_get_style_source()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_source(
    map: mln_map,
    source_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe {
            query(
                map,
                completion,
                |map| map.style_source(id),
                |info| LentSources(info.into_iter().filter_map(LentSource::new).collect()),
            )
        }
    })
}

/// `mln_map_set_style_source_volatile()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_source_volatile(
    map: mln_map,
    source_id: mln_buffer_view,
    is_volatile: bool,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_style_source_volatile(id, is_volatile)) }
    })
}

/// `mln_map_list_style_sources()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_list_style_sources(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe {
            query(map, completion, ::mln_runtime::Map::style_sources, |sources| {
                LentSources(sources.into_iter().filter_map(LentSource::new).collect())
            })
        }
    })
}

// MARK: - GeoJSON sources

/// `mln_map_add_geo_json_source()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_add_geo_json_source(
    map: mln_map,
    source_id: mln_buffer_view,
    options: *const mln_geo_json_source_options,
    attribution: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let functions = Arc::clone(map::resolve(map)?.map.registry().functions());
        // SAFETY: the caller's contract, for each input.
        let (id, attribution, mut options) = unsafe {
            (
                required_text(source_id, "source_id")?,
                optional_text(attribution, "attribution")?,
                geojson_options(options, &functions)?,
            )
        };
        options.attribution = attribution;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.add_geojson_source(id, options)) }
    })
}

/// `mln_map_set_geo_json_source_url()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_geo_json_source_url(
    map: mln_map,
    source_id: mln_buffer_view,
    url: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, url) = unsafe { (required_text(source_id, "source_id")?, required_text(url, "url")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_geojson_source_url(id, url)) }
    })
}

/// `mln_map_set_geo_json_source_data()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_geo_json_source_data(
    map: mln_map,
    source_id: mln_buffer_view,
    data: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let id = unsafe { required_text(source_id, "source_id") }?;
        if data.size == 0 {
            return Err(Error::invalid_argument("data must not be empty"));
        }
        // SAFETY: the caller's contract.
        let bytes = unsafe { buffer::bytes(data, "data") }?;
        // Text that isn't UTF-8 isn't JSON, which the command reports.
        let checked = core::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|error| Error::invalid_argument(format!("GeoJSON data is not valid JSON: {error}")));
        // SAFETY: the caller's contract.
        unsafe { command_with(map, completion, checked, |map, json| map.set_geojson_source_data(id, json)) }
    })
}

/// `mln_map_set_geo_json_source_synchronous_tiling()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_geo_json_source_synchronous_tiling(
    map: mln_map,
    source_id: mln_buffer_view,
    enabled: bool,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_geojson_source_synchronous_tiling(id, enabled)) }
    })
}

// MARK: - Custom sources

type TileCallback = unsafe extern "C" fn(*mut c_void, mln_map, mln_buffer_view, mln_canonical_tile_id);

/// The host's tile callbacks of one custom source, and the map and source
/// they name. Its registration releases the user data once the map lets go
/// of the source.
struct TileCallbacks {
    registration: Registration,
    fetch_tile: TileCallback,
    cancel_tile: Option<TileCallback>,
    map: mln_map,
    source_id: Arc<LentText>,
}

impl TileCallbacks {
    fn call(&self, callback: TileCallback, tile: CanonicalTileID) {
        let (map, source_id) = (self.map, Arc::clone(&self.source_id));
        let tile = mln_canonical_tile_id { z: tile.z.into(), x: tile.x, y: tile.y };
        // A released queue refuses the call, which then never happens.
        let _ = self.registration.deliver(move |user_data: UserData| {
            // SAFETY: the host's tile callback with its user data, and a
            // source ID that stays valid until it returns.
            unsafe { callback(user_data.get(), map, source_id.view(), tile) };
        });
    }
}

/// What the map holds for a custom source whose tiles take `D`: the host's
/// callbacks, which the source's tile functions reach only weakly, so that
/// they drop as the map lets go of the source rather than as the source's
/// providers do, and the handles that answer the source's tiles.
struct HeldCallbacks<D> {
    _callbacks: Arc<TileCallbacks>,
    handles: Arc<SourceHandles<D>>,
}

/// The source's tile functions over `callbacks`, which they hold weakly. A
/// fetch keeps the handle it gets in `handles`.
fn tile_functions<D: Clone + 'static>(
    callbacks: &Arc<TileCallbacks>,
    handles: &Arc<SourceHandles<D>>,
) -> TileFunctions<D> {
    let (fetch, handles) = (Arc::downgrade(callbacks), Arc::clone(handles));
    let fetch_tile: TileFunction<D> = Arc::new(move |tile: &CanonicalTileID, handle: &CustomSourceHandle<D>| {
        if let Some(callbacks) = fetch.upgrade() {
            handles.keep(handle);
            callbacks.call(callbacks.fetch_tile, *tile);
        }
    });
    let cancel_tile = callbacks.cancel_tile.is_some().then(|| {
        let cancel = Arc::downgrade(callbacks);
        let cancel: TileFunction<D> = Arc::new(move |tile: &CanonicalTileID, _: &CustomSourceHandle<D>| {
            if let Some(callbacks) = cancel.upgrade()
                && let Some(cancel_tile) = callbacks.cancel_tile
            {
                callbacks.call(cancel_tile, *tile);
            }
        });
        cancel
    });
    TileFunctions { fetch_tile: Some(fetch_tile), cancel_tile }
}

/// The handles that a custom source's providers asked the host through,
/// which the source's commands answer through: the renderer's, and a former
/// renderer's while its provider lives, so that an answer reaches whichever
/// asked.
struct SourceHandles<D>(parking_lot::Mutex<Vec<CustomSourceHandle<D>>>);

impl<D> Default for SourceHandles<D> {
    fn default() -> Self {
        SourceHandles(parking_lot::Mutex::new(Vec::new()))
    }
}

impl<D: Clone> SourceHandles<D> {
    /// Keeps `handle`, and lets go of those whose provider is gone.
    fn keep(&self, handle: &CustomSourceHandle<D>) {
        let mut handles = self.0.lock();
        handles.retain(|kept| !kept.is_closed());
        if !handles.iter().any(|kept| kept.ptr_eq(handle)) {
            handles.push(handle.clone());
        }
    }

    /// Hands `value` to `act` with each handle.
    fn each<V: Clone>(&self, value: V, act: impl Fn(&CustomSourceHandle<D>, V)) {
        let handles = self.0.lock();
        if let Some((last, rest)) = handles.split_last() {
            for handle in rest {
                act(handle, value.clone());
            }
            act(last, value);
        }
    }
}

/// Sends the command that adds the custom source that `source` makes from
/// its tile functions over `callbacks`, which the map holds for as long as
/// the style holds the source. The user data belongs to the library from
/// the moment the command could run, and returns to the caller when it
/// can't be sent.
fn add_callback_source<D: Clone + Send + 'static>(
    callbacks: TileCallbacks,
    source: impl FnOnce(TileFunctions<D>) -> Source,
    send: impl FnOnce(Source, Box<dyn std::any::Any + Send>) -> Result<(), Error>,
) -> Result<(), Error> {
    let callbacks = Arc::new(callbacks);
    callbacks.registration.accept();
    let handles = Arc::default();
    let source = source(tile_functions(&callbacks, &handles));
    let sent = send(source, Box::new(HeldCallbacks { _callbacks: Arc::clone(&callbacks), handles }));
    if sent.is_err() {
        // This handle outlives the copies that the failed call dropped, so
        // the registration drops unaccepted.
        callbacks.registration.revoke();
    }
    sent
}

/// Sends the command that answers the custom source `id` whose tiles take
/// `D`, sources that `kind` names, as in `a custom geometry source`: it
/// makes the answer's value, then hands it to `act` with each of the
/// source's handles.
fn answer<D: Clone + Send + 'static, V: Clone + Send + 'static>(
    map: &::mln_runtime::Map,
    id: String,
    kind: &'static str,
    value: impl FnOnce() -> Result<V, mln_style::error::Error> + Send + 'static,
    act: impl Fn(&CustomSourceHandle<D>, V) + Send + 'static,
) -> Result<Completion<Applied>, mln_style::error::Error> {
    map.with_held_source::<HeldCallbacks<D>>(id.clone(), move |held| {
        let value = value()?;
        let held = held.map_err(|error| match error {
            HeldSourceError::NotHeld => {
                mln_style::error::Error::invalid_argument(format!("source \"{id}\" is not {kind}"))
            }
            error @ HeldSourceError::NoSource => error.into_error(&id),
        })?;
        held.handles.each(value, act);
        Ok(())
    })
}

/// Parses GeoJSON text, on the runtime's thread, as the features a custom
/// geometry tile draws: its tiles draw only a feature collection, so a lone
/// feature or geometry becomes one.
fn tile_geojson(json: &str) -> Result<GeoJson, mln_style::error::Error> {
    let geojson: GeoJson = serde_json::from_str(json).map_err(|error| {
        let what = if error.is_data() { "invalid" } else { "not valid JSON" };
        mln_style::error::Error::invalid_argument(format!("GeoJSON data is {what}: {error}"))
    })?;
    Ok(match geojson {
        GeoJson::FeatureCollection(_) => geojson,
        GeoJson::Feature(feature) => GeoJson::from(vec![feature]),
        GeoJson::Geometry(geometry) => GeoJson::from(vec![geojson::Feature::from(geometry)]),
    })
}

/// `mln_map_add_custom_geometry_source()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_add_custom_geometry_source(
    map: mln_map,
    source_id: mln_buffer_view,
    options: *const mln_custom_geometry_source_options,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        if options.is_null() {
            return Err(Error::invalid_argument("options must not be null"));
        }
        // SAFETY: the caller's contract.
        let options = unsafe { abi::read_sized(options) }?;
        let known = MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_MIN_ZOOM
            | MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_MAX_ZOOM
            | MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_TOLERANCE
            | MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_TILE_SIZE
            | MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_BUFFER
            | MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_CLIP
            | MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_WRAP;
        let fields = abi::Fields::new(options.fields, known, "mln_custom_geometry_source_options.fields")?;
        let zooms = zoom_range(
            fields.get(MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_MIN_ZOOM, options.min_zoom),
            fields.get(MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_MAX_ZOOM, options.max_zoom),
            32,
        )?;
        let defaults = TileOptions::default();
        let tolerance = tolerance(
            fields.get(MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_TOLERANCE, options.tolerance).unwrap_or(defaults.tolerance),
        )?;
        // The map scales a tile's geometry to the tile extent by the whole
        // number extent / tile size, and keeps the scaled buffer in 16 bits.
        let extent = constants::EXTENT as u32;
        let tile_size = fields
            .get(MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_TILE_SIZE, options.tile_size)
            .unwrap_or(defaults.tile_size.into());
        if !tile_size.is_power_of_two() || tile_size > extent {
            return Err(Error::invalid_argument("tile_size must be a power of two within [1, 8192]"));
        }
        let max_buffer = u32::from(u16::MAX) / (extent / tile_size);
        let buffer =
            fields.get(MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_BUFFER, options.buffer).unwrap_or(defaults.buffer.into());
        if buffer > max_buffer {
            return Err(Error::invalid_argument(format!(
                "buffer must be at most {max_buffer} for a tile_size of {tile_size}"
            )));
        }
        let tile_options = TileOptions {
            tolerance,
            tile_size: tile_size as u16,
            buffer: buffer as u16,
            clip: fields.get(MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_CLIP, options.clip).unwrap_or(defaults.clip),
            wrap: fields.get(MLN_CUSTOM_GEOMETRY_SOURCE_OPTION_WRAP, options.wrap).unwrap_or(defaults.wrap),
        };
        let Some(fetch_tile) = options.fetch_tile else {
            return Err(Error::invalid_argument("custom source requires a callback"));
        };
        let registration =
            Registration::new("custom source", true, options.user_data, options.release_user_data, options.queue)?;
        let callbacks = TileCallbacks {
            registration,
            fetch_tile,
            cancel_tile: options.cancel_tile,
            map,
            source_id: Arc::new(LentText::new(&id)),
        };
        let source = |tile_functions| {
            let options = CustomGeometrySourceOptions {
                tile_options: Arc::new(tile_options),
                zoom_range: zooms,
                tile_functions: Arc::new(tile_functions),
            };
            Source::new(&id, SourceData::<CustomGeometrySourceType>::new(options))
        };
        add_callback_source(callbacks, source, |source, held| {
            // SAFETY: the caller's contract.
            unsafe { command(map, completion, |map| map.add_source_holding(source, held)) }
        })
    })
}

/// `mln_map_set_custom_geometry_source_tile_data()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_custom_geometry_source_tile_data(
    map: mln_map,
    source_id: mln_buffer_view,
    tile_id: mln_canonical_tile_id,
    data: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, json) = unsafe { (required_text(source_id, "source_id")?, required_text(data, "data")?) };
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::tile_id(tile_id), |map, tile| {
                let geojson = move || tile_geojson(&json);
                answer(map, id, "a custom geometry source", geojson, move |handle, geojson| {
                    handle.set_tile_data(tile, geojson);
                })
            })
        }
    })
}

/// `mln_map_set_custom_geometry_source_tile_error()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_custom_geometry_source_tile_error(
    map: mln_map,
    source_id: mln_buffer_view,
    tile_id: mln_canonical_tile_id,
    message: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, message) =
            unsafe { (required_text(source_id, "source_id")?, buffer::text(message, "message")?.to_owned()) };
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::tile_id(tile_id), |map, tile| {
                let error = move || Ok(mln_style::error::Error::failed(message));
                answer::<GeoJson, _>(map, id, "a custom geometry source", error, move |handle, error| {
                    handle.set_tile_error(tile, error);
                })
            })
        }
    })
}

/// `mln_map_invalidate_custom_geometry_source_tile()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_custom_geometry_source_tile(
    map: mln_map,
    source_id: mln_buffer_view,
    tile_id: mln_canonical_tile_id,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::tile_id(tile_id), |map, tile| {
                answer::<GeoJson, _>(
                    map,
                    id,
                    "a custom geometry source",
                    || Ok(()),
                    move |handle, ()| handle.invalidate_tile(tile),
                )
            })
        }
    })
}

/// `mln_map_invalidate_custom_geometry_source_region()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_custom_geometry_source_region(
    map: mln_map,
    source_id: mln_buffer_view,
    bounds: mln_lat_lng_bounds,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::bounds(bounds), |map, bounds| {
                let region = move || Ok(bounds);
                answer::<GeoJson, _>(map, id, "a custom geometry source", region, CustomSourceHandle::invalidate_region)
            })
        }
    })
}

/// `mln_map_add_custom_vector_source()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_add_custom_vector_source(
    map: mln_map,
    source_id: mln_buffer_view,
    options: *const mln_custom_vector_source_options,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        if options.is_null() {
            return Err(Error::invalid_argument("options must not be null"));
        }
        // SAFETY: the caller's contract.
        let options = unsafe { abi::read_sized(options) }?;
        let known = MLN_CUSTOM_VECTOR_SOURCE_OPTION_MIN_ZOOM | MLN_CUSTOM_VECTOR_SOURCE_OPTION_MAX_ZOOM;
        let fields = abi::Fields::new(options.fields, known, "mln_custom_vector_source_options.fields")?;
        let zooms = zoom_range(
            fields.get(MLN_CUSTOM_VECTOR_SOURCE_OPTION_MIN_ZOOM, options.min_zoom),
            fields.get(MLN_CUSTOM_VECTOR_SOURCE_OPTION_MAX_ZOOM, options.max_zoom),
            32,
        )?;
        let Some(fetch_tile) = options.fetch_tile else {
            return Err(Error::invalid_argument("custom source requires a callback"));
        };
        let registration =
            Registration::new("custom source", true, options.user_data, options.release_user_data, options.queue)?;
        let callbacks = TileCallbacks {
            registration,
            fetch_tile,
            cancel_tile: options.cancel_tile,
            map,
            source_id: Arc::new(LentText::new(&id)),
        };
        let source = |tile_functions| {
            let options = CustomVectorSourceOptions { zoom_range: zooms, tile_functions: Arc::new(tile_functions) };
            Source::new(&id, SourceData::<CustomVectorSourceType>::new(options))
        };
        add_callback_source(callbacks, source, |source, held| {
            // SAFETY: the caller's contract.
            unsafe { command(map, completion, |map| map.add_source_holding(source, held)) }
        })
    })
}

/// `mln_map_set_custom_vector_source_tile_data()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_custom_vector_source_tile_data(
    map: mln_map,
    source_id: mln_buffer_view,
    tile_id: mln_canonical_tile_id,
    encoding: mln_style_vector_tile_encoding,
    data: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        let format = match encoding {
            MLN_STYLE_VECTOR_TILE_ENCODING_MVT => TileDataFormat::Mvt,
            MLN_STYLE_VECTOR_TILE_ENCODING_MLT => TileDataFormat::Mlt,
            _ => return Err(Error::invalid_argument("encoding is invalid")),
        };
        // SAFETY: the caller's contract.
        let bytes = unsafe { buffer::bytes(data, "data") }?;
        let data = Some(bytes.to_vec()).filter(|bytes| !bytes.is_empty());
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::tile_id(tile_id), |map, tile| {
                let data = move || Ok((data.map(Arc::new), format));
                answer::<CustomVectorTileData, _>(map, id, "a custom vector source", data, move |handle, data| {
                    handle.set_tile_data(tile, data);
                })
            })
        }
    })
}

/// `mln_map_set_custom_vector_source_tile_error()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_custom_vector_source_tile_error(
    map: mln_map,
    source_id: mln_buffer_view,
    tile_id: mln_canonical_tile_id,
    message: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, message) =
            unsafe { (required_text(source_id, "source_id")?, buffer::text(message, "message")?.to_owned()) };
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::tile_id(tile_id), |map, tile| {
                let error = move || Ok(mln_style::error::Error::failed(message));
                answer::<CustomVectorTileData, _>(map, id, "a custom vector source", error, move |handle, error| {
                    handle.set_tile_error(tile, error);
                })
            })
        }
    })
}

/// `mln_map_invalidate_custom_vector_source_tile()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_custom_vector_source_tile(
    map: mln_map,
    source_id: mln_buffer_view,
    tile_id: mln_canonical_tile_id,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::tile_id(tile_id), |map, tile| {
                answer::<CustomVectorTileData, _>(
                    map,
                    id,
                    "a custom vector source",
                    || Ok(()),
                    move |handle, ()| handle.invalidate_tile(tile),
                )
            })
        }
    })
}

/// `mln_map_invalidate_custom_vector_source_region()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_custom_vector_source_region(
    map: mln_map,
    source_id: mln_buffer_view,
    bounds: mln_lat_lng_bounds,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, self::bounds(bounds), |map, bounds| {
                let region = move || Ok(bounds);
                answer::<CustomVectorTileData, _>(
                    map,
                    id,
                    "a custom vector source",
                    region,
                    CustomSourceHandle::invalidate_region,
                )
            })
        }
    })
}

// MARK: - Images

/// `mln_map_set_style_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_image(
    map: mln_map,
    image_id: mln_buffer_view,
    image: *const mln_premultiplied_rgba8_image,
    options: *const mln_style_image_options,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each input.
        let image = unsafe { style_image(required_text(image_id, "image_id")?, image, options) }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_style_image(image)) }
    })
}

/// `mln_map_remove_style_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_remove_style_image(
    map: mln_map,
    image_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(image_id, "image_id") }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.remove_style_image(id)) }
    })
}

/// `mln_map_get_style_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_image(
    map: mln_map,
    image_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(image_id, "image_id") }?;
        // SAFETY: the caller's contract.
        unsafe { query(map, completion, |map| map.style_image(id), |image| LentImages(image.map(LentImage::new))) }
    })
}

// MARK: - Image sources

/// `mln_map_add_image_source_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_add_image_source_image(
    map: mln_map,
    source_id: mln_buffer_view,
    coordinates: *const mln_lat_lng,
    coordinate_count: usize,
    image: *const mln_premultiplied_rgba8_image,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each input.
        let (id, corners, image) = unsafe {
            (required_text(source_id, "source_id")?, corners(coordinates, coordinate_count)?, self::image(image)?)
        };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.add_image_source(id, corners, image)) }
    })
}

/// `mln_map_set_image_source_url()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_image_source_url(
    map: mln_map,
    source_id: mln_buffer_view,
    url: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, url) = unsafe { (required_text(source_id, "source_id")?, required_text(url, "url")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_image_source_url(id, url)) }
    })
}

/// `mln_map_set_image_source_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_image_source_image(
    map: mln_map,
    source_id: mln_buffer_view,
    image: *const mln_premultiplied_rgba8_image,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each input.
        let (id, image) = unsafe { (required_text(source_id, "source_id")?, self::image(image)?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_image_source_image(id, image)) }
    })
}

/// `mln_map_set_image_source_coordinates()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_image_source_coordinates(
    map: mln_map,
    source_id: mln_buffer_view,
    coordinates: *const mln_lat_lng,
    coordinate_count: usize,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each input.
        let (id, corners) =
            unsafe { (required_text(source_id, "source_id")?, corners(coordinates, coordinate_count)?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_image_source_coordinates(id, corners)) }
    })
}

/// `mln_map_get_image_source_coordinates()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_image_source_coordinates(
    map: mln_map,
    source_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(source_id, "source_id") }?;
        // SAFETY: the caller's contract.
        unsafe {
            query(
                map,
                completion,
                |map| map.image_source_coordinates(id),
                |corners| Plain(corners.into_iter().map(geo::from_lat_lng).collect()),
            )
        }
    })
}

// MARK: - Layers

/// `mln_map_add_style_layer_json()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_add_style_layer_json(
    map: mln_map,
    layer_json: mln_buffer_view,
    before_layer_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (json, before) =
            unsafe { (required_text(layer_json, "layer_json")?, optional_text(before_layer_id, "before_layer_id")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.add_style_layer_json(json, before)) }
    })
}

/// `mln_map_remove_style_layer()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_remove_style_layer(
    map: mln_map,
    layer_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(layer_id, "layer_id") }?;
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.remove_style_layer(id)) }
    })
}

/// `mln_map_get_style_layer()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_layer(
    map: mln_map,
    layer_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(layer_id, "layer_id") }?;
        // SAFETY: the caller's contract.
        unsafe {
            query(
                map,
                completion,
                |map| map.style_layer(id),
                |layer| LentLayers(layer.into_iter().map(LentLayer::new).collect()),
            )
        }
    })
}

/// `mln_map_list_style_layers()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_list_style_layers(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe {
            query(map, completion, ::mln_runtime::Map::style_layers, |layers| {
                LentLayers(layers.into_iter().map(LentLayer::new).collect())
            })
        }
    })
}

/// `mln_map_move_style_layer()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_move_style_layer(
    map: mln_map,
    layer_id: mln_buffer_view,
    before_layer_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, before) =
            unsafe { (required_text(layer_id, "layer_id")?, optional_text(before_layer_id, "before_layer_id")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.move_style_layer(id, before)) }
    })
}

/// `mln_map_get_style_layer_json()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_layer_json(
    map: mln_map,
    layer_id: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let id = unsafe { required_text(layer_id, "layer_id") }?;
        // SAFETY: the caller's contract.
        unsafe { query(map, completion, |map| map.style_layer_json(id), |text| optional_text_value(text.as_deref())) }
    })
}

/// `mln_map_set_style_layer_property()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_layer_property(
    map: mln_map,
    layer_id: mln_buffer_view,
    property_name: mln_buffer_view,
    value: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, name, value) = unsafe {
            (
                required_text(layer_id, "layer_id")?,
                required_text(property_name, "property_name")?,
                required_text(value, "value")?,
            )
        };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_style_layer_property(id, name, value)) }
    })
}

/// `mln_map_get_style_layer_property()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_layer_property(
    map: mln_map,
    layer_id: mln_buffer_view,
    property_name: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (id, name) =
            unsafe { (required_text(layer_id, "layer_id")?, required_text(property_name, "property_name")?) };
        // SAFETY: the caller's contract.
        unsafe {
            query(
                map,
                completion,
                |map| map.style_layer_property(id, name),
                |text| optional_text_value(text.as_deref()),
            )
        }
    })
}

// MARK: - Root properties and the light

/// `mln_map_set_style_root_property()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_root_property(
    map: mln_map,
    property_name: mln_buffer_view,
    value: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (name, value) = unsafe { (required_text(property_name, "property_name")?, required_text(value, "value")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_style_root_property(name, value)) }
    })
}

/// `mln_map_get_style_root_property()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_root_property(
    map: mln_map,
    property_name: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let name = unsafe { required_text(property_name, "property_name") }?;
        // SAFETY: the caller's contract.
        unsafe {
            query(map, completion, |map| map.style_root_property(name), |text| optional_text_value(text.as_deref()))
        }
    })
}

/// `mln_map_set_style_light_property()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_light_property(
    map: mln_map,
    property_name: mln_buffer_view,
    value: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract, for each view.
        let (name, value) = unsafe { (required_text(property_name, "property_name")?, required_text(value, "value")?) };
        // SAFETY: the caller's contract.
        unsafe { command(map, completion, |map| map.set_style_light_property(name, value)) }
    })
}

/// `mln_map_get_style_light_property()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_light_property(
    map: mln_map,
    property_name: mln_buffer_view,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let name = unsafe { required_text(property_name, "property_name") }?;
        // SAFETY: the caller's contract.
        unsafe {
            query(map, completion, |map| map.style_light_property(name), |text| optional_text_value(text.as_deref()))
        }
    })
}

// MARK: - Transitions

/// A transition's milliseconds as a duration: finite, not negative, and
/// within the duration's range.
fn transition_duration(milliseconds: f64, name: &str) -> Result<Duration, Error> {
    let nanos = milliseconds * 1e6;
    if milliseconds.is_finite() && milliseconds >= 0.0 && nanos < u64::MAX as f64 {
        Ok(Duration::from_nanos(nanos.round() as u64))
    } else {
        Err(Error::invalid_argument(format!(
            "transition {name} must be finite, not negative, and fit the native duration range"
        )))
    }
}

fn transition_options(options: &mln_style_transition_options) -> Result<TransitionOptions, Error> {
    let known = MLN_STYLE_TRANSITION_OPTION_DURATION
        | MLN_STYLE_TRANSITION_OPTION_DELAY
        | MLN_STYLE_TRANSITION_OPTION_ENABLE_PLACEMENT_TRANSITIONS
        | MLN_STYLE_TRANSITION_OPTION_EASING;
    let fields = abi::Fields::new(options.fields, known, "mln_style_transition_options.fields")?;
    let duration = fields
        .get(MLN_STYLE_TRANSITION_OPTION_DURATION, options.duration_ms)
        .map(|duration| transition_duration(duration, "duration_ms"))
        .transpose()?;
    let delay = fields
        .get(MLN_STYLE_TRANSITION_OPTION_DELAY, options.delay_ms)
        .map(|delay| transition_duration(delay, "delay_ms"))
        .transpose()?;
    let placement = fields
        .get(MLN_STYLE_TRANSITION_OPTION_ENABLE_PLACEMENT_TRANSITIONS, options.enable_placement_transitions)
        .unwrap_or(true);
    let easing = fields
        .get(MLN_STYLE_TRANSITION_OPTION_EASING, options.easing)
        .map(|easing| [easing.x1, easing.y1, easing.x2, easing.y2]);
    if let Some([x1, y1, x2, y2]) = easing
        && (![x1, y1, x2, y2].iter().all(|value| value.is_finite())
            || !(0.0..=1.0).contains(&x1)
            || !(0.0..=1.0).contains(&x2))
    {
        return Err(Error::invalid_argument(
            "transition easing x values must be within [0, 1] and all easing values must be finite",
        ));
    }
    Ok(TransitionOptions { easing, ..TransitionOptions::new(duration, delay, placement) })
}

fn from_transition_options(options: TransitionOptions) -> mln_style_transition_options {
    let milliseconds = |duration: Duration| duration.as_nanos() as f64 / 1e6;
    mln_style_transition_options {
        size: size_of::<mln_style_transition_options>() as u32,
        // The style always holds whether placements fade.
        fields: MLN_STYLE_TRANSITION_OPTION_ENABLE_PLACEMENT_TRANSITIONS
            | options.duration.map_or(0, |_| MLN_STYLE_TRANSITION_OPTION_DURATION)
            | options.delay.map_or(0, |_| MLN_STYLE_TRANSITION_OPTION_DELAY)
            | options.easing.map_or(0, |_| MLN_STYLE_TRANSITION_OPTION_EASING),
        duration_ms: options.duration.map_or(0.0, milliseconds),
        delay_ms: options.delay.map_or(0.0, milliseconds),
        enable_placement_transitions: options.enable_placement_transitions,
        easing: options.easing.map_or(mln_unit_bezier { x1: 0.0, y1: 0.0, x2: 0.0, y2: 0.0 }, |[x1, y1, x2, y2]| {
            mln_unit_bezier { x1, y1, x2, y2 }
        }),
    }
}

/// `mln_map_set_style_transition_options()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_set_style_transition_options(
    map: mln_map,
    options: *const mln_style_transition_options,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        if options.is_null() {
            return Err(Error::invalid_argument("options must not be null"));
        }
        // SAFETY: the caller's contract.
        let options = unsafe { abi::read_sized(options) }?;
        // The header has the command, not the call, refuse what the fields
        // hold.
        // SAFETY: the caller's contract.
        unsafe {
            command_with(map, completion, transition_options(&options), |map, options| {
                map.set_style_transition_options(options)
            })
        }
    })
}

/// `mln_map_get_style_transition_options()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_get_style_transition_options(
    map: mln_map,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe {
            query(map, completion, ::mln_runtime::Map::style_transition_options, |options| {
                Plain(vec![from_transition_options(options)])
            })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(width: u32, height: u32, stride: u32, bytes: &[u8]) -> mln_premultiplied_rgba8_image {
        mln_premultiplied_rgba8_image {
            size: size_of::<mln_premultiplied_rgba8_image>() as u32,
            width,
            height,
            stride,
            pixels: bytes.as_ptr(),
            byte_length: bytes.len(),
        }
    }

    #[test]
    fn padded_rows_pack_and_short_buffers_fail() {
        let padded = [1, 2, 3, 4, 9, 9, 5, 6, 7, 8, 9, 9];
        // SAFETY: local images over `padded`.
        unsafe {
            let packed = image(&pixels(1, 2, 6, &padded)).unwrap();
            assert_eq!(packed.data, [1, 2, 3, 4, 5, 6, 7, 8]);
            // The last row needs no padding.
            assert!(image(&pixels(1, 2, 6, &padded[..10])).is_ok());
            assert_eq!(image(&pixels(1, 2, 6, &padded[..9])).unwrap_err().message(), "image byte_length is too small");
            assert!(image(&pixels(1, 2, 3, &padded)).unwrap_err().message().contains("stride"));
            assert!(image(&pixels(0, 2, 6, &padded)).unwrap_err().message().contains("dimensions"));
            let no_pixels = mln_premultiplied_rgba8_image { pixels: core::ptr::null(), ..pixels(1, 1, 4, &padded) };
            assert_eq!(image(&raw const no_pixels).unwrap_err().message(), "image pixels must not be null");
        }
    }

    #[test]
    fn stretches_widen_and_increase() {
        let check = |intervals: &[(f32, f32)]| {
            let intervals: Vec<_> = intervals.iter().map(|&(from, to)| mln_image_stretch { from, to }).collect();
            // SAFETY: a local array of the count passed.
            unsafe { stretches(intervals.as_ptr(), intervals.len(), "stretch_x") }
                .map_err(|error| error.message().to_owned())
        };
        assert_eq!(check(&[(0.0, 1.0), (1.0, 2.0)]).unwrap(), [(0.0, 1.0), (1.0, 2.0)]);
        assert_eq!(check(&[(2.0, 1.0)]).unwrap_err(), "stretch_x intervals must have a positive width");
        assert_eq!(
            check(&[(0.0, 2.0), (1.0, 3.0)]).unwrap_err(),
            "stretch_x intervals must increase and must not overlap"
        );
        assert_eq!(check(&[(0.0, f32::NAN)]).unwrap_err(), "stretch_x intervals must be finite");
    }

    #[test]
    fn tile_ids_and_bounds_stay_on_the_globe() {
        assert!(tile_id(mln_canonical_tile_id { z: 1, x: 1, y: 1 }).is_ok());
        let outside = tile_id(mln_canonical_tile_id { z: 1, x: 2, y: 0 }).unwrap_err();
        assert!(outside.message().contains("within zoom bounds"));
        let point = |latitude, longitude| mln_lat_lng { latitude, longitude };
        assert!(bounds(mln_lat_lng_bounds { southwest: point(-1.0, -1.0), northeast: point(1.0, 1.0) }).is_ok());
        let inverted = bounds(mln_lat_lng_bounds { southwest: point(1.0, 1.0), northeast: point(-1.0, -1.0) });
        assert!(inverted.unwrap_err().message().contains("southwest must be less than or equal"));
    }

    #[test]
    fn transitions_round_trip_in_milliseconds_and_with_their_easing() {
        let options = mln_style_transition_options {
            size: size_of::<mln_style_transition_options>() as u32,
            fields: MLN_STYLE_TRANSITION_OPTION_DURATION
                | MLN_STYLE_TRANSITION_OPTION_DELAY
                | MLN_STYLE_TRANSITION_OPTION_EASING,
            duration_ms: 250.0,
            delay_ms: 0.5,
            enable_placement_transitions: false,
            easing: mln_unit_bezier { x1: 0.1, y1: -0.5, x2: 0.25, y2: 1.5 },
        };
        let read = from_transition_options(transition_options(&options).unwrap());
        assert_eq!((read.duration_ms, read.delay_ms, read.enable_placement_transitions), (250.0, 0.5, true));
        let easing = read.easing;
        assert_eq!([easing.x1, easing.y1, easing.x2, easing.y2], [0.1, -0.5, 0.25, 1.5]);
        assert_eq!(read.fields, options.fields | MLN_STYLE_TRANSITION_OPTION_ENABLE_PLACEMENT_TRANSITIONS);
        for easing in [
            mln_unit_bezier { x1: -0.1, ..options.easing },
            mln_unit_bezier { x2: 1.1, ..options.easing },
            mln_unit_bezier { y1: f64::NAN, ..options.easing },
        ] {
            let error = transition_options(&mln_style_transition_options { easing, ..options }).unwrap_err();
            assert!(error.message().contains("easing"), "{error}");
        }
        for (duration_ms, delay_ms, name) in
            [(-1.0, 0.0, "duration_ms"), (0.0, f64::INFINITY, "delay_ms"), (1e20, 0.0, "duration_ms")]
        {
            let error =
                transition_options(&mln_style_transition_options { duration_ms, delay_ms, ..options }).unwrap_err();
            assert!(error.message().contains(name), "{error}");
        }
        let unknown = mln_style_transition_options { fields: 1 << 31, ..options };
        assert!(transition_options(&unknown).unwrap_err().message().contains("unknown bits"));
    }

    #[test]
    fn geojson_options_reject_malformed_cluster_properties_at_once() {
        let options = |properties: &'static str| mln_geo_json_source_options {
            size: size_of::<mln_geo_json_source_options>() as u32,
            cluster_properties: mln_buffer_view { data: properties.as_ptr().cast(), size: properties.len() },
            // SAFETY: zeros are valid options, which set no fields.
            ..unsafe { core::mem::zeroed() }
        };
        let check = |properties| {
            // SAFETY: local options, whose text outlives the call.
            unsafe { geojson_options(&options(properties), &Functions::with_builtins()) }
        };
        let parsed = check(r#"{"total":["+",["get","weight"]]}"#).unwrap();
        assert_eq!(parsed.cluster_properties.as_deref(), Some(r#"{"total":["+",["get","weight"]]}"#));
        assert!(check("[]").unwrap_err().message().contains("must contain a JSON object"));
        assert!(check(r#"{"total":5}"#).unwrap_err().message().contains("GeoJSON source options"));
        assert!(check(r#"{"total":NaN}"#).unwrap_err().message().contains("cluster_properties"));
        assert_eq!(check("").unwrap(), GeoJsonSourceOptions::default());
    }
}
