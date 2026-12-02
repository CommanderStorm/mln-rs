//! `style.h`: the sources, layers, images, light, global state and
//! transitions of a map's style.

use std::sync::Arc;
use std::time::Duration;

use ::mln_runtime::{Applied, GeoJsonSourceOptions, LayerInfo, SourceInfo};
use mln_style::TransitionOptions;
use mln_style::bitmap::PremultipliedImage;
use mln_style::expression::Functions;
use mln_style::geo::{LatLng, LatLngBounds};
use mln_style::image::{ImageContent, StyleImage, TextFit};
use mln_style::size::Size;
use mln_style::source::StyleSourceType;
use mln_style::sources::{GeoJsonSourceType, ImageSourceType, RasterDemSourceType, RasterSourceType, VectorSourceType};
use mln_style::tile_id::CanonicalTileID;
use mln_style::tileset::{RasterEncoding, Scheme, VectorEncoding};

use crate::buffer::LentText;
use crate::completion::{self, CompletionValue, PendingCompletion, Plain};
use crate::error::Error;
use crate::generated::abi::{
    KNOWN_GEO_JSON_SOURCE_OPTION_FIELDS, KNOWN_STYLE_IMAGE_OPTION_FIELDS, KNOWN_STYLE_TRANSITION_OPTION_FIELDS,
};
use crate::generated::types::{
    MLN_GEO_JSON_SOURCE_OPTION_BUFFER, MLN_GEO_JSON_SOURCE_OPTION_CLUSTER, MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MAX_ZOOM,
    MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_MIN_POINTS, MLN_GEO_JSON_SOURCE_OPTION_CLUSTER_RADIUS,
    MLN_GEO_JSON_SOURCE_OPTION_LINE_METRICS, MLN_GEO_JSON_SOURCE_OPTION_MAX_ZOOM, MLN_GEO_JSON_SOURCE_OPTION_MIN_ZOOM,
    MLN_GEO_JSON_SOURCE_OPTION_TOLERANCE, MLN_STYLE_IMAGE_INFO_CONTENT, MLN_STYLE_IMAGE_INFO_TEXT_FIT_HEIGHT,
    MLN_STYLE_IMAGE_INFO_TEXT_FIT_WIDTH, MLN_STYLE_IMAGE_OPTION_CONTENT, MLN_STYLE_IMAGE_OPTION_KEEP_UNUSED,
    MLN_STYLE_IMAGE_OPTION_PIXEL_RATIO, MLN_STYLE_IMAGE_OPTION_SDF, MLN_STYLE_IMAGE_OPTION_STRETCH_X,
    MLN_STYLE_IMAGE_OPTION_STRETCH_Y, MLN_STYLE_IMAGE_OPTION_TEXT_FIT_HEIGHT, MLN_STYLE_IMAGE_OPTION_TEXT_FIT_WIDTH,
    MLN_STYLE_IMAGE_TEXT_FIT_PROPORTIONAL, MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_ONLY,
    MLN_STYLE_IMAGE_TEXT_FIT_STRETCH_OR_SHRINK, MLN_STYLE_LAYER_VISIBILITY_NONE, MLN_STYLE_LAYER_VISIBILITY_VISIBLE,
    MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX, MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM, MLN_STYLE_SOURCE_INFO_BOUNDS,
    MLN_STYLE_SOURCE_INFO_GEO_JSON, MLN_STYLE_SOURCE_INFO_RASTER_ENCODING, MLN_STYLE_SOURCE_INFO_TILE_JSON,
    MLN_STYLE_SOURCE_INFO_TILE_SIZE, MLN_STYLE_SOURCE_INFO_VECTOR_ENCODING, MLN_STYLE_SOURCE_TYPE_GEO_JSON,
    MLN_STYLE_SOURCE_TYPE_IMAGE, MLN_STYLE_SOURCE_TYPE_RASTER, MLN_STYLE_SOURCE_TYPE_RASTER_DEM,
    MLN_STYLE_SOURCE_TYPE_UNKNOWN, MLN_STYLE_SOURCE_TYPE_VECTOR, MLN_STYLE_TILE_SCHEME_TMS, MLN_STYLE_TILE_SCHEME_XYZ,
    MLN_STYLE_TRANSITION_OPTION_DELAY, MLN_STYLE_TRANSITION_OPTION_DURATION, MLN_STYLE_TRANSITION_OPTION_EASING,
    MLN_STYLE_TRANSITION_OPTION_ENABLE_PLACEMENT_TRANSITIONS, MLN_STYLE_VECTOR_TILE_ENCODING_MLT,
    MLN_STYLE_VECTOR_TILE_ENCODING_MVT, mln_buffer_view, mln_canonical_tile_id, mln_completion, mln_diagnostic,
    mln_geo_json_source_options, mln_image_content, mln_image_stretch, mln_lat_lng, mln_lat_lng_bounds, mln_map,
    mln_premultiplied_rgba8_image, mln_status, mln_style_image_info, mln_style_image_options, mln_style_image_text_fit,
    mln_style_layer_info, mln_style_source_info, mln_style_source_tile_info, mln_style_source_type,
    mln_style_transition_options, mln_style_vector_tile_encoding, mln_unit_bezier,
};
use crate::map::{self, command, query};
use crate::{abi, buffer, geo, parse_thread};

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
pub(crate) unsafe fn fail_in_order(map: mln_map, completion: *const mln_completion, error: Error) -> Result<(), Error> {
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

/// Runs a command with a value that was checked after the arguments, so a
/// failure in `checked` settles through the completion in command order.
///
/// # Safety
///
/// `completion` is null or points to a readable completion descriptor.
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
pub(crate) fn tile_id(tile: mln_canonical_tile_id) -> Result<CanonicalTileID, Error> {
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
pub(crate) fn bounds(bounds: mln_lat_lng_bounds) -> Result<LatLngBounds, Error> {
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
    let fields = abi::Fields::new(
        options.map_or(0, |options| options.fields),
        KNOWN_STYLE_IMAGE_OPTION_FIELDS,
        "mln_style_image_options.fields",
    )?;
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
pub(crate) fn whole_zoom(zoom: f64, maximum: u8, name: &str) -> Result<u8, Error> {
    if zoom.is_finite() && (0.0..=f64::from(maximum)).contains(&zoom) && zoom.fract() == 0.0 {
        Ok(zoom as u8)
    } else {
        Err(Error::invalid_argument(format!("{name} must be an integer within [0, {maximum}]")))
    }
}

pub(crate) fn tolerance(tolerance: f64) -> Result<f64, Error> {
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
    let fields =
        abi::Fields::new(options.fields, KNOWN_GEO_JSON_SOURCE_OPTION_FIELDS, "mln_geo_json_source_options.fields")?;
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

/// The header's type of sources of the type `name`.
fn source_type(name: &str) -> mln_style_source_type {
    [
        (VectorSourceType::INFO, MLN_STYLE_SOURCE_TYPE_VECTOR),
        (RasterSourceType::INFO, MLN_STYLE_SOURCE_TYPE_RASTER),
        (RasterDemSourceType::INFO, MLN_STYLE_SOURCE_TYPE_RASTER_DEM),
        (GeoJsonSourceType::INFO, MLN_STYLE_SOURCE_TYPE_GEO_JSON),
        (ImageSourceType::INFO, MLN_STYLE_SOURCE_TYPE_IMAGE),
    ]
    .into_iter()
    .find_map(|(info, type_)| (info.name == name).then_some(type_))
    .unwrap_or(MLN_STYLE_SOURCE_TYPE_UNKNOWN)
}

const fn vector_encoding(encoding: VectorEncoding) -> mln_style_vector_tile_encoding {
    match encoding {
        VectorEncoding::Mapbox => MLN_STYLE_VECTOR_TILE_ENCODING_MVT,
        VectorEncoding::Mlt => MLN_STYLE_VECTOR_TILE_ENCODING_MLT,
    }
}

/// A GeoJSON source's options with every field set.
fn from_geojson_options(
    options: &GeoJsonSourceOptions,
    cluster_properties: mln_buffer_view,
) -> mln_geo_json_source_options {
    mln_geo_json_source_options {
        size: size_of::<mln_geo_json_source_options>() as u32,
        fields: KNOWN_GEO_JSON_SOURCE_OPTION_FIELDS,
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
    fn new(info: SourceInfo) -> Self {
        Self {
            type_: source_type(info.source_type),
            id: LentText::new(&info.id),
            attribution: LentText::new(info.attribution.as_deref().unwrap_or_default()),
            url: LentText::new(info.url.as_deref().unwrap_or_default()),
            tile_urls: info.tiles.iter().flat_map(|tiles| &tiles.urls).map(|url| LentText::new(url)).collect(),
            cluster_properties: LentText::new(
                info.geojson.as_ref().and_then(|geojson| geojson.cluster_properties.as_deref()).unwrap_or_default(),
            ),
            info,
        }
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
                    Scheme::Xyz => MLN_STYLE_TILE_SCHEME_XYZ,
                    Scheme::Tms => MLN_STYLE_TILE_SCHEME_TMS,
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
                |info| LentSources(info.into_iter().map(LentSource::new).collect()),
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
                LentSources(sources.into_iter().map(LentSource::new).collect())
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
            query(map, completion, |map| map.image_source_coordinates(id), |corners| corners.map(geo::from_lat_lng))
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

// MARK: - Transitions

fn transition_options(options: &mln_style_transition_options) -> Result<TransitionOptions, Error> {
    let fields =
        abi::Fields::new(options.fields, KNOWN_STYLE_TRANSITION_OPTION_FIELDS, "mln_style_transition_options.fields")?;
    let duration = fields
        .get(MLN_STYLE_TRANSITION_OPTION_DURATION, options.duration_ms)
        .map(|duration| abi::duration_ms(duration, "transition duration_ms"))
        .transpose()?;
    let delay = fields
        .get(MLN_STYLE_TRANSITION_OPTION_DELAY, options.delay_ms)
        .map(|delay| abi::duration_ms(delay, "transition delay_ms"))
        .transpose()?;
    let placement = fields
        .get(MLN_STYLE_TRANSITION_OPTION_ENABLE_PLACEMENT_TRANSITIONS, options.enable_placement_transitions)
        .unwrap_or(true);
    let easing = fields
        .get(MLN_STYLE_TRANSITION_OPTION_EASING, options.easing)
        .map(|easing| abi::unit_bezier(easing, "transition easing"))
        .transpose()?;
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
                Plain(from_transition_options(options))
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
