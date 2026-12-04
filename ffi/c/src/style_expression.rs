//! `style_expression.h`: style expressions parsed and evaluated without a map.
//!
//! Both run on the [`parse_thread`](crate::parse_thread), so a deep expression
//! needs no stack from the caller's thread.

use core::ffi::c_char;
use std::sync::Arc;

use mln_style::collections::VecSet;
use mln_style::conversion::Convertible;
use mln_style::expression::{
    CameraContext, Dependency, EvaluationContext, Expr, Functions, ParsingContext, Type, TypeAnnotationOption,
};
use mln_style::feature::{Feature, Value as JsonValue, ValueObject};
use mln_style::tile_id::CanonicalTileID;

use crate::abi::{self, Fields};
use crate::error::Error;
use crate::generated::abi::{KNOWN_STYLE_EXPRESSION_INPUT_FIELDS, KNOWN_STYLE_EXPRESSION_OPTION_FIELDS};
use crate::generated::types::{
    MLN_STYLE_EXPRESSION_INPUT_CAMERA, MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID,
    MLN_STYLE_EXPRESSION_INPUT_COLOR_RAMP_PARAMETER, MLN_STYLE_EXPRESSION_INPUT_ZOOM,
    MLN_STYLE_EXPRESSION_OPTION_EXPECTED_TYPE, MLN_STYLE_EXPRESSION_OPTION_REGISTRY, MLN_STYLE_EXPRESSION_TYPE_ARRAY,
    MLN_STYLE_EXPRESSION_TYPE_BOOLEAN, MLN_STYLE_EXPRESSION_TYPE_COLOR, MLN_STYLE_EXPRESSION_TYPE_FORMATTED,
    MLN_STYLE_EXPRESSION_TYPE_IMAGE, MLN_STYLE_EXPRESSION_TYPE_NUMBER, MLN_STYLE_EXPRESSION_TYPE_OBJECT,
    MLN_STYLE_EXPRESSION_TYPE_PADDING, MLN_STYLE_EXPRESSION_TYPE_STRING, MLN_STYLE_EXPRESSION_TYPE_VALUE,
    MLN_STYLE_EXPRESSION_TYPE_VARIABLE_ANCHOR_OFFSET_COLLECTION, mln_buffer_view, mln_diagnostic, mln_status,
    mln_style_expression, mln_style_expression_camera, mln_style_expression_info, mln_style_expression_inputs,
    mln_style_expression_options, mln_style_expression_type, mln_style_expression_type_kind,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::{buffer, geo, parse_thread, registry};

/// Parsed expressions, which only evaluation reads, so any number of threads
/// may evaluate one at once.
static EXPRESSIONS: HandleTable<Expr> = HandleTable::new(HandleKind::StyleExpression);

/// The text that a caller's view names, as an owned copy for the parse
/// thread.
///
/// # Safety
///
/// As for [`buffer::text`].
unsafe fn owned_text(view: mln_buffer_view, name: &str) -> Result<String, Error> {
    if view.size == 0 {
        return Err(Error::invalid_argument(format!("{name} must not be empty")));
    }
    // SAFETY: the caller's contract.
    Ok(unsafe { buffer::text(view, name) }?.to_owned())
}

/// [`owned_text`] for an optional input, which an empty view leaves out.
///
/// # Safety
///
/// As for [`buffer::text`].
unsafe fn optional_text(view: mln_buffer_view, name: &str) -> Result<Option<String>, Error> {
    if view.size == 0 {
        return Ok(None);
    }
    // SAFETY: the caller's contract.
    unsafe { owned_text(view, name) }.map(Some)
}

fn parse_json(text: &str, name: &str) -> Result<serde_json::Value, Error> {
    serde_json::from_str(text).map_err(|error| Error::invalid_argument(format!("{name} is not valid JSON: {error}")))
}

fn type_kind(kind: mln_style_expression_type_kind) -> Option<Type> {
    Some(match kind {
        MLN_STYLE_EXPRESSION_TYPE_VALUE => Type::Value,
        MLN_STYLE_EXPRESSION_TYPE_NUMBER => Type::Number,
        MLN_STYLE_EXPRESSION_TYPE_STRING => Type::String,
        MLN_STYLE_EXPRESSION_TYPE_BOOLEAN => Type::Boolean,
        MLN_STYLE_EXPRESSION_TYPE_COLOR => Type::Color,
        MLN_STYLE_EXPRESSION_TYPE_OBJECT => Type::Object,
        MLN_STYLE_EXPRESSION_TYPE_FORMATTED => Type::Formatted,
        MLN_STYLE_EXPRESSION_TYPE_IMAGE => Type::Image,
        MLN_STYLE_EXPRESSION_TYPE_PADDING => Type::Padding,
        MLN_STYLE_EXPRESSION_TYPE_VARIABLE_ANCHOR_OFFSET_COLLECTION => Type::VariableAnchorOffsetCollection,
        _ => return None,
    })
}

fn expected_type(expected: mln_style_expression_type) -> Result<Type, Error> {
    if expected.kind != MLN_STYLE_EXPRESSION_TYPE_ARRAY {
        return type_kind(expected.kind).ok_or_else(|| Error::invalid_argument("expected_type.kind is unknown"));
    }
    if expected.item_kind == MLN_STYLE_EXPRESSION_TYPE_ARRAY {
        return Err(Error::invalid_argument("expected_type.item_kind must not be an array"));
    }
    let item =
        type_kind(expected.item_kind).ok_or_else(|| Error::invalid_argument("expected_type.item_kind is unknown"))?;
    Ok(match expected.item_count {
        0 => Type::array(item),
        count => Type::array_n(item, count as usize),
    })
}

/// The type and function registry that a caller's options name, if any.
///
/// # Safety
///
/// `options` is null or valid for [`abi::read_sized`].
unsafe fn read_options(options: *const mln_style_expression_options) -> Result<(Option<Type>, Arc<Functions>), Error> {
    if options.is_null() {
        return Ok((None, Functions::with_builtins()));
    }
    // SAFETY: non-null, and the caller's contract. Keep uninitialized optional
    // members unread until their mask bits are verified.
    let raw = unsafe { abi::read_sized_uninit(options) }?;
    let ptr = raw.as_ptr();
    // SAFETY: `fields` is always initialized (or zero-padded by `read_sized_uninit`).
    let fields_bits = unsafe { core::ptr::addr_of!((*ptr).fields).read() };
    let fields = Fields::new(fields_bits, KNOWN_STYLE_EXPRESSION_OPTION_FIELDS, "mln_style_expression_options.fields")?;
    let expected = fields
        .has(MLN_STYLE_EXPRESSION_OPTION_EXPECTED_TYPE)
        .then(|| unsafe { core::ptr::addr_of!((*ptr).expected_type).read() })
        .map(expected_type)
        .transpose()?;
    let functions = match fields
        .has(MLN_STYLE_EXPRESSION_OPTION_REGISTRY)
        .then(|| unsafe { core::ptr::addr_of!((*ptr).registry).read() })
    {
        Some(handle) if handle != handles::NULL => Arc::clone(registry::resolve(handle)?.registry.functions()),
        _ => Functions::with_builtins(),
    };
    Ok((expected, functions))
}

fn parse(json: &str, expected: Option<Type>, functions: &Arc<Functions>) -> Result<Expr, Error> {
    let document = parse_json(json, "expression")?;
    // A result that must be a string is coerced rather than asserted, as a
    // string layer property's is.
    let annotation = (expected == Some(Type::String)).then_some(TypeAnnotationOption::Coerce);
    let mut context = match expected {
        Some(expected) => ParsingContext::with_expected(functions, expected),
        None => ParsingContext::new(functions),
    };
    let Some(parsed) = context.parse_expression(&Convertible::from(&document), annotation) else {
        return Err(Error::invalid_argument(format!("expression: {}", context.combined_errors())));
    };
    // No value of another type holds a collator, so checking the result's
    // type keeps every result serializable.
    if parsed.ty() == Type::Collator {
        return Err(Error::invalid_argument("expression: a collator result has no JSON form"));
    }
    Ok(parsed)
}

/// `mln_style_expression_create()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_style_expression_create(
    expression: mln_buffer_view,
    options: *const mln_style_expression_options,
    out_expression: *mut mln_style_expression,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let out_expression = unsafe { handles::out_handle(out_expression, "out_expression") }?;
        // SAFETY: the caller's contract.
        let (expected, functions) = unsafe { read_options(options) }?;
        // SAFETY: the caller's contract.
        let json = unsafe { owned_text(expression, "expression") }?;
        let parsed = parse_thread::run(move || parse(&json, expected, &functions))??;
        *out_expression = EXPRESSIONS.insert(Arc::new(parsed))?;
        Ok(())
    })
}

/// `mln_style_expression_release()`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_style_expression_release(expression: mln_style_expression) {
    crate::export::catch_and_log(|| drop(release(expression)));
}

/// Releases `expression`, as `mln_style_expression_release()` does.
pub(crate) fn release(expression: mln_style_expression) -> Result<(), Error> {
    // An evaluation that is running finishes with its own reference.
    EXPRESSIONS.remove(expression).map(drop)
}

/// `mln_style_expression_get_info()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_style_expression_get_info(
    expression: mln_style_expression,
    out_info: *mut mln_style_expression_info,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_info), {
        let expression = EXPRESSIONS.get(expression)?;
        let info = mln_style_expression_info {
            size: 0,
            is_feature_constant: !expression.has(Dependency::FEATURE),
            is_zoom_constant: !expression.has(Dependency::ZOOM),
        };
        // SAFETY: the caller's contract.
        unsafe { abi::write_sized(out_info, &info) }
    })
}

/// The inputs of one evaluation, copied from the caller's for the parse
/// thread. The JSON ones are still text.
#[derive(Default)]
struct Inputs {
    zoom: Option<f64>,
    color_ramp_parameter: Option<f64>,
    feature: Option<String>,
    feature_state: Option<String>,
    global_state: Option<String>,
    canonical_tile_id: Option<CanonicalTileID>,
    available_images: VecSet<String>,
    camera: Option<CameraContext>,
}

fn finite(value: Option<f64>, name: &str) -> Result<Option<f64>, Error> {
    match value {
        Some(value) if !value.is_finite() => Err(Error::invalid_argument(format!("{name} must be finite"))),
        value => Ok(value),
    }
}

fn finite_required(value: f64, name: &str) -> Result<f64, Error> {
    if !value.is_finite() {
        return Err(Error::invalid_argument(format!("{name} must be finite")));
    }
    Ok(value)
}

fn read_camera(camera: mln_style_expression_camera) -> Result<CameraContext, Error> {
    Ok(CameraContext {
        zoom: finite_required(camera.zoom, "camera.zoom")?,
        bearing: finite_required(camera.bearing, "camera.bearing")?,
        pitch: finite_required(camera.pitch, "camera.pitch")?,
        roll: finite_required(camera.roll, "camera.roll")?,
        field_of_view: finite_required(camera.field_of_view, "camera.field_of_view")?,
        center: geo::lat_lng(camera.center)?,
        center_altitude: finite_required(camera.center_altitude, "camera.center_altitude")?,
        viewport_width: finite_required(camera.viewport_width, "camera.viewport_width")?,
        viewport_height: finite_required(camera.viewport_height, "camera.viewport_height")?,
        meters_per_pixel: finite_required(camera.meters_per_pixel, "camera.meters_per_pixel")?,
        is_globe: camera.is_globe,
    })
}

/// Checks and copies a caller's inputs.
///
/// # Safety
///
/// `inputs` is null or valid for [`abi::read_sized`], and its views and its
/// image array are valid for the header's use of them.
unsafe fn read_inputs(inputs: *const mln_style_expression_inputs) -> Result<Inputs, Error> {
    if inputs.is_null() {
        return Ok(Inputs::default());
    }
    // SAFETY: non-null, and the caller's contract. Keep uninitialized optional
    // members (such as `camera` with its `bool is_globe`) unread until their
    // mask bits are verified.
    let raw = unsafe { abi::read_sized_uninit(inputs) }?;
    let ptr = raw.as_ptr();
    // SAFETY: `fields`, buffer views, and `available_images`/`available_image_count`
    // are always initialized (or zero-padded by `read_sized_uninit`).
    let fields_bits = unsafe { core::ptr::addr_of!((*ptr).fields).read() };
    let fields = Fields::new(fields_bits, KNOWN_STYLE_EXPRESSION_INPUT_FIELDS, "mln_style_expression_inputs.fields")?;
    let zoom = finite(
        fields.has(MLN_STYLE_EXPRESSION_INPUT_ZOOM).then(|| unsafe { core::ptr::addr_of!((*ptr).zoom).read() }),
        "zoom",
    )?;
    let color_ramp_parameter = finite(
        fields
            .has(MLN_STYLE_EXPRESSION_INPUT_COLOR_RAMP_PARAMETER)
            .then(|| unsafe { core::ptr::addr_of!((*ptr).color_ramp_parameter).read() }),
        "color_ramp_parameter",
    )?;
    // SAFETY: the caller's contract, for each view.
    let (feature, feature_state, global_state) = unsafe {
        (
            optional_text(core::ptr::addr_of!((*ptr).feature).read(), "feature")?,
            optional_text(core::ptr::addr_of!((*ptr).feature_state).read(), "feature_state")?,
            optional_text(core::ptr::addr_of!((*ptr).global_state).read(), "global_state")?,
        )
    };
    let canonical_tile_id = fields
        .has(MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID)
        .then(|| unsafe { core::ptr::addr_of!((*ptr).canonical_tile_id).read() })
        .map(|tile| geo::canonical_tile_id(tile, "canonical_tile_id"))
        .transpose()?;
    let available_image_count = unsafe { core::ptr::addr_of!((*ptr).available_image_count).read() };
    let available_images_ptr = unsafe { core::ptr::addr_of!((*ptr).available_images).read() };
    let available_images = if available_image_count == 0 {
        VecSet::new()
    } else if available_images_ptr.is_null() {
        return Err(Error::invalid_argument("available_images must not be null when available_image_count is nonzero"));
    } else {
        // SAFETY: non-null, and the caller's contract: the array has
        // `available_image_count` views.
        let views = unsafe { core::slice::from_raw_parts(available_images_ptr, available_image_count) };
        // SAFETY: the caller's contract, for each view.
        views.iter().map(|view| unsafe { owned_text(*view, "available image ID") }).collect::<Result<_, _>>()?
    };
    let camera = fields
        .has(MLN_STYLE_EXPRESSION_INPUT_CAMERA)
        .then(|| unsafe { core::ptr::addr_of!((*ptr).camera).read() })
        .map(read_camera)
        .transpose()?;
    Ok(Inputs {
        zoom,
        color_ramp_parameter,
        feature,
        feature_state,
        global_state,
        canonical_tile_id,
        available_images,
        camera,
    })
}

fn parse_feature(text: &str) -> Result<Feature<f64>, Error> {
    let invalid = |error: geojson::Error| Error::invalid_argument(format!("feature is invalid: {error}"));
    match serde_json::from_value(parse_json(text, "feature")?).map_err(geojson::Error::from).map_err(invalid)? {
        geojson::GeoJson::Feature(feature) => Feature::try_from(feature).map_err(invalid),
        _ => Err(Error::invalid_argument("feature must contain one GeoJSON Feature")),
    }
}

fn parse_object(text: Option<&str>, name: &str) -> Result<Option<ValueObject>, Error> {
    let Some(text) = text else { return Ok(None) };
    let document = parse_json(text, name)?;
    if !document.is_object() {
        return Err(Error::invalid_argument(format!("{name} must contain a JSON object")));
    }
    match JsonValue::from(document) {
        JsonValue::Object(object) => Ok(Some(object)),
        _ => Err(Error::invalid_argument(format!("{name} must contain a JSON object"))),
    }
}

/// Evaluates `expression` and writes its result as JSON.
fn evaluate(expression: &Expr, inputs: &Inputs) -> Result<String, Error> {
    let feature = inputs.feature.as_deref().map(parse_feature).transpose()?;
    let feature_state = parse_object(inputs.feature_state.as_deref(), "feature_state")?;
    let global_state = parse_object(inputs.global_state.as_deref(), "global_state")?;
    let context = EvaluationContext {
        zoom: inputs.zoom,
        color_ramp_parameter: inputs.color_ramp_parameter,
        feature_state: feature_state.as_ref(),
        global_state: global_state.as_ref(),
        canonical: inputs.canonical_tile_id.as_ref(),
        available_images: Some(&inputs.available_images),
        camera: inputs.camera,
        ..EvaluationContext::default()
    };
    let result = match &feature {
        Some(feature) => mln_style::expression::evaluate_feature_with_context(expression, feature, context),
        None => expression.evaluate(&context),
    };
    let result = result.map_err(|error| Error::invalid_argument(format!("expression: {}", error.message())))?;
    // A NaN or infinite number becomes null, as `JSON.stringify()` writes it.
    Ok(mln_style::conversion::value_to_json(&mln_style::expression::value::to_feature_value(&result)).to_string())
}

/// `mln_style_expression_evaluate()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_style_expression_evaluate(
    expression: mln_style_expression,
    inputs: *const mln_style_expression_inputs,
    out_json: *mut c_char,
    json_capacity: usize,
    out_json_length: *mut usize,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_json_length), {
        if out_json.is_null() && json_capacity != 0 {
            return Err(Error::invalid_argument("out_json must not be null when json_capacity is nonzero"));
        }
        let expression = EXPRESSIONS.get(expression)?;
        // SAFETY: the caller's contract.
        let inputs = unsafe { read_inputs(inputs) }?;
        let json = parse_thread::run(move || evaluate(&expression, &inputs))??;
        // SAFETY: the caller's contract.
        unsafe { buffer::write_text(&json, out_json, json_capacity, out_json_length, ("out_json", "out_json_length")) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::types::MLN_STATUS_OK;

    /// What `json` evaluates to without inputs, as JSON.
    fn evaluate(json: &str) -> String {
        let text = mln_buffer_view { data: json.as_ptr().cast(), size: json.len() };
        let mut expression = handles::NULL;
        let mut result = [0 as c_char; 64];
        let mut length = 0;
        // SAFETY: locals that outlive the calls, the capacity of `result`,
        // and null diagnostics.
        unsafe {
            let status =
                mln_style_expression_create(text, core::ptr::null(), &raw mut expression, core::ptr::null_mut());
            assert_eq!(status, MLN_STATUS_OK);
            let status = mln_style_expression_evaluate(
                expression,
                core::ptr::null(),
                result.as_mut_ptr(),
                result.len(),
                &raw mut length,
                core::ptr::null_mut(),
            );
            assert_eq!(status, MLN_STATUS_OK);
        }
        mln_style_expression_release(expression);
        String::from_utf8(result[..length].iter().map(|byte| byte.to_ne_bytes()[0]).collect()).unwrap()
    }

    #[test]
    fn the_deepest_expression_parses_and_evaluates_on_a_small_stack() {
        // serde_json's recursion limit, as nested sums, from a thread with
        // musl's default stack.
        let depth = 126;
        let json = format!("{}1{}", r#"["+", 1, "#.repeat(depth), "]".repeat(depth));
        let result =
            std::thread::Builder::new().stack_size(128 << 10).spawn(move || evaluate(&json)).unwrap().join().unwrap();
        assert_eq!(result, format!("{}.0", depth + 1));
    }

    #[test]
    fn unset_camera_input_is_never_materialized() {
        let mut raw = core::mem::MaybeUninit::<mln_style_expression_inputs>::zeroed();
        let ptr = raw.as_mut_ptr();
        // SAFETY: initialize required fields while filling the omitted `camera`
        // bytes with `0xFF` (invalid `bool` representation for `is_globe`).
        unsafe {
            core::ptr::addr_of_mut!((*ptr).size).write(size_of::<mln_style_expression_inputs>() as u32);
            core::ptr::addr_of_mut!((*ptr).fields).write(MLN_STYLE_EXPRESSION_INPUT_ZOOM);
            core::ptr::addr_of_mut!((*ptr).zoom).write(5.0);
            core::ptr::write_bytes(core::ptr::addr_of_mut!((*ptr).camera), 0xFF, 1);
        }
        let inputs = unsafe { read_inputs(raw.as_ptr()) }.unwrap();
        assert_eq!(inputs.zoom, Some(5.0));
        assert!(inputs.camera.is_none());
    }

    #[test]
    fn unset_options_are_never_materialized() {
        let mut raw = core::mem::MaybeUninit::<mln_style_expression_options>::uninit();
        let ptr = raw.as_mut_ptr();
        // SAFETY: initialize only `size` and `fields = 0`, leaving omitted
        // optional members uninitialized so an eager read triggers UB under Miri.
        unsafe {
            core::ptr::addr_of_mut!((*ptr).size).write(size_of::<mln_style_expression_options>() as u32);
            core::ptr::addr_of_mut!((*ptr).fields).write(0);
        }
        let (expected, _functions) = unsafe { read_options(raw.as_ptr()) }.unwrap();
        assert!(expected.is_none());
    }

    #[test]
    fn builtin_pitch_and_bearing_read_camera_inputs() {
        let json = r#"["+", ["pitch"], ["bearing"]]"#;
        let text = mln_buffer_view { data: json.as_ptr().cast(), size: json.len() };
        let mut expression = handles::NULL;
        assert_eq!(
            unsafe { mln_style_expression_create(text, core::ptr::null(), &raw mut expression, core::ptr::null_mut()) },
            MLN_STATUS_OK
        );

        let inputs = mln_style_expression_inputs {
            size: size_of::<mln_style_expression_inputs>() as u32,
            fields: MLN_STYLE_EXPRESSION_INPUT_CAMERA,
            zoom: 0.0,
            color_ramp_parameter: 0.0,
            feature: mln_buffer_view { data: core::ptr::null(), size: 0 },
            feature_state: mln_buffer_view { data: core::ptr::null(), size: 0 },
            global_state: mln_buffer_view { data: core::ptr::null(), size: 0 },
            canonical_tile_id: crate::generated::types::mln_canonical_tile_id { z: 0, x: 0, y: 0 },
            available_images: core::ptr::null(),
            available_image_count: 0,
            camera: mln_style_expression_camera {
                zoom: 12.0,
                bearing: -15.0,
                pitch: 45.0,
                roll: 0.0,
                field_of_view: 36.87,
                center: crate::generated::types::mln_lat_lng { latitude: 0.0, longitude: 0.0 },
                center_altitude: 0.0,
                viewport_width: 512.0,
                viewport_height: 512.0,
                meters_per_pixel: 1.0,
                is_globe: false,
            },
        };
        let mut out = [0 as c_char; 64];
        let mut length = 0;
        assert_eq!(
            unsafe {
                mln_style_expression_evaluate(
                    expression,
                    &raw const inputs,
                    out.as_mut_ptr(),
                    out.len(),
                    &raw mut length,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );
        let result = String::from_utf8(out[..length].iter().map(|b| b.to_ne_bytes()[0]).collect()).unwrap();
        assert_eq!(result, "30.0");

        // Without camera inputs, both default to 0.
        assert_eq!(
            unsafe {
                mln_style_expression_evaluate(
                    expression,
                    core::ptr::null(),
                    out.as_mut_ptr(),
                    out.len(),
                    &raw mut length,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );
        let default_result = String::from_utf8(out[..length].iter().map(|b| b.to_ne_bytes()[0]).collect()).unwrap();
        assert_eq!(default_result, "0.0");
        mln_style_expression_release(expression);
    }
}
