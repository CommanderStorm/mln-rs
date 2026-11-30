//! `style_expression.h`: style expressions parsed and evaluated without a map.
//!
//! Both run on the [`parse_thread`](crate::parse_thread), so a deep expression
//! needs no stack from the caller's thread.

use core::ffi::c_char;
use std::sync::Arc;

use mln_style::collections::VecSet;
use mln_style::conversion::Convertible;
use mln_style::expression::{
    Dependency, EvaluationContext, Expr, Functions, ParsingContext, Type, TypeAnnotationOption,
};
use mln_style::feature::{Feature, Value as JsonValue, ValueObject};
use mln_style::tile_id::CanonicalTileID;

use crate::abi::{self, Fields};
use crate::error::Error;
use crate::generated::types::{
    MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID, MLN_STYLE_EXPRESSION_INPUT_COLOR_RAMP_PARAMETER,
    MLN_STYLE_EXPRESSION_INPUT_ZOOM, MLN_STYLE_EXPRESSION_OPTION_EXPECTED_TYPE, MLN_STYLE_EXPRESSION_TYPE_ARRAY,
    MLN_STYLE_EXPRESSION_TYPE_BOOLEAN, MLN_STYLE_EXPRESSION_TYPE_COLOR, MLN_STYLE_EXPRESSION_TYPE_FORMATTED,
    MLN_STYLE_EXPRESSION_TYPE_IMAGE, MLN_STYLE_EXPRESSION_TYPE_NUMBER, MLN_STYLE_EXPRESSION_TYPE_OBJECT,
    MLN_STYLE_EXPRESSION_TYPE_PADDING, MLN_STYLE_EXPRESSION_TYPE_STRING, MLN_STYLE_EXPRESSION_TYPE_VALUE,
    MLN_STYLE_EXPRESSION_TYPE_VARIABLE_ANCHOR_OFFSET_COLLECTION, mln_buffer_view, mln_diagnostic, mln_status,
    mln_style_expression, mln_style_expression_info, mln_style_expression_inputs, mln_style_expression_options,
    mln_style_expression_type, mln_style_expression_type_kind,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::{buffer, geo, parse_thread};

abi::versioned!(mln_style_expression_info, mln_style_expression_inputs, mln_style_expression_options);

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

/// The type that a caller's options require of the result, if any.
///
/// # Safety
///
/// `options` is null or valid for [`abi::read_sized`].
unsafe fn read_expected_type(options: *const mln_style_expression_options) -> Result<Option<Type>, Error> {
    if options.is_null() {
        return Ok(None);
    }
    // SAFETY: non-null, and the caller's contract.
    let options = unsafe { abi::read_sized(options) }?;
    let fields =
        Fields::new(options.fields, MLN_STYLE_EXPRESSION_OPTION_EXPECTED_TYPE, "mln_style_expression_options.fields")?;
    fields.get(MLN_STYLE_EXPRESSION_OPTION_EXPECTED_TYPE, options.expected_type).map(expected_type).transpose()
}

fn parse(json: &str, expected: Option<Type>) -> Result<Expr, Error> {
    let document = parse_json(json, "expression")?;
    // GL JS's createExpression() coerces a result that must be a string
    // rather than asserting it, as a string layer property does.
    let annotation = (expected == Some(Type::String)).then_some(TypeAnnotationOption::Coerce);
    // Standalone expressions belong to no map, so to no runtime's
    // registrations.
    let functions = Functions::with_builtins();
    let mut context = match expected {
        Some(expected) => ParsingContext::with_expected(&functions, expected),
        None => ParsingContext::new(&functions),
    };
    let Some(parsed) = context.parse_expression(&Convertible::from(&document), annotation) else {
        return Err(Error::invalid_argument(format!("expression: {}", context.combined_errors())));
    };
    // No value of another type holds a collator, so checking the result's
    // type keeps every result serializable.
    if parsed.type_() == Type::Collator {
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
        let expected = unsafe { read_expected_type(options) }?;
        // SAFETY: the caller's contract.
        let json = unsafe { owned_text(expression, "expression") }?;
        let parsed = parse_thread::run(move || parse(&json, expected))??;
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
}

fn finite(value: Option<f64>, name: &str) -> Result<Option<f64>, Error> {
    match value {
        Some(value) if !value.is_finite() => Err(Error::invalid_argument(format!("{name} must be finite"))),
        value => Ok(value),
    }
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
    // SAFETY: non-null, and the caller's contract.
    let inputs = unsafe { abi::read_sized(inputs) }?;
    let fields = Fields::new(
        inputs.fields,
        MLN_STYLE_EXPRESSION_INPUT_ZOOM
            | MLN_STYLE_EXPRESSION_INPUT_COLOR_RAMP_PARAMETER
            | MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID,
        "mln_style_expression_inputs.fields",
    )?;
    let zoom = finite(fields.get(MLN_STYLE_EXPRESSION_INPUT_ZOOM, inputs.zoom), "zoom")?;
    let color_ramp_parameter = finite(
        fields.get(MLN_STYLE_EXPRESSION_INPUT_COLOR_RAMP_PARAMETER, inputs.color_ramp_parameter),
        "color_ramp_parameter",
    )?;
    // SAFETY: the caller's contract, for each view.
    let (feature, feature_state, global_state) = unsafe {
        (
            optional_text(inputs.feature, "feature")?,
            optional_text(inputs.feature_state, "feature_state")?,
            optional_text(inputs.global_state, "global_state")?,
        )
    };
    let canonical_tile_id = fields
        .get(MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID, inputs.canonical_tile_id)
        .map(|tile| geo::canonical_tile_id(tile, "canonical_tile_id"))
        .transpose()?;
    let available_images = if inputs.available_image_count == 0 {
        VecSet::new()
    } else if inputs.available_images.is_null() {
        return Err(Error::invalid_argument("available_images must not be null when available_image_count is nonzero"));
    } else {
        // SAFETY: non-null, and the caller's contract: the array has
        // `available_image_count` views.
        let views = unsafe { core::slice::from_raw_parts(inputs.available_images, inputs.available_image_count) };
        // SAFETY: the caller's contract, for each view.
        views.iter().map(|view| unsafe { owned_text(*view, "available image ID") }).collect::<Result<_, _>>()?
    };
    Ok(Inputs { zoom, color_ramp_parameter, feature, feature_state, global_state, canonical_tile_id, available_images })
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
}
