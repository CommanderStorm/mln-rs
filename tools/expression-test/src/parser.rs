use std::path::Path;

use mln_style::collections::VecSet;
use mln_style::conversion::Convertible;
use mln_style::expression::type_::{self, Type};
use mln_style::expression::{Dependency, Expr, Functions, ParsingContext};
use mln_style::feature::{Feature, Identifier, Value, ValueObject};
use mln_style::tile_id::CanonicalTileID;

pub(crate) struct Input {
    pub(crate) zoom: Option<f64>,
    pub(crate) pitch: Option<f64>,
    pub(crate) bearing: Option<f64>,
    pub(crate) heatmap_density: Option<f64>,
    pub(crate) elevation: Option<f32>,
    pub(crate) feature_state: Option<ValueObject>,
    pub(crate) canonical: Option<CanonicalTileID>,
    pub(crate) available_images: VecSet<String>,
    pub(crate) feature: Feature<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Compiled {
    pub(crate) success: bool,
    pub(crate) is_feature_constant: bool,
    pub(crate) is_zoom_constant: bool,
    pub(crate) serialized_type: String,
    pub(crate) errors: Vec<Value>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TestResult {
    pub(crate) compiled: Compiled,
    pub(crate) expression: Option<Value>,
    pub(crate) outputs: Option<Value>,
    pub(crate) serialized: Option<Value>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PropertySpec {
    pub(crate) ty: String,
    pub(crate) value: String,
    pub(crate) length: usize,
    pub(crate) is_data_driven: bool,
    pub(crate) interpolated: bool,
    pub(crate) expression: Option<Value>,
}

pub(crate) struct TestData {
    pub(crate) inputs: Vec<Input>,
    /// The test's `globalState`, which every input evaluates with.
    pub(crate) global_state: ValueObject,
    pub(crate) expected: TestResult,
    pub(crate) result: TestResult,
    pub(crate) recompiled: TestResult,
    pub(crate) spec: Option<PropertySpec>,
    pub(crate) document: serde_json::Value,
}

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    let text = std::fs::read_to_string(path).map_err(|_| format!("Unable to open file {}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub(crate) fn json_to_value(jsvalue: &serde_json::Value) -> Option<Value> {
    match jsvalue {
        serde_json::Value::Null => Some(Value::Null),
        serde_json::Value::Array(a) => Some(Value::Array(a.iter().filter_map(json_to_value).collect())),
        serde_json::Value::Object(o) => {
            let mut value_map = ValueObject::new();
            for (k, v) in o {
                if let Some(value) = json_to_value(v) {
                    value_map.entry(k.clone()).or_insert(value);
                }
            }
            Some(Value::Object(value_map))
        }
        v => Convertible::from(v).to_value(),
    }
}

fn string_to_type(t: &str) -> Type {
    match t {
        "null" => Type::Null,
        "string" | "number-format" => Type::String,
        "number" => Type::Number,
        // A layer filter is a boolean.
        "boolean" | "filter" => Type::Boolean,
        "object" => Type::Object,
        "color" => Type::Color,
        "value" => Type::Value,
        "formatted" => Type::Formatted,
        "resolvedImage" => Type::Image,
        "padding" => Type::Padding,
        "projectionDefinition" => Type::ProjectionDefinition,
        "variableAnchorOffsetCollection" => Type::VariableAnchorOffsetCollection,
        "colorArray" => Type::ColorArray,
        "numberArray" => Type::NumberArray,
        _ => {
            // Should not reach.
            debug_assert!(false, "unknown type {t}");
            Type::Null
        }
    }
}

fn to_expression_type(spec: &PropertySpec) -> Option<Type> {
    if spec.ty == "array" {
        let item_type = if spec.value.is_empty() { Type::Value } else { string_to_type(&spec.value) };
        if spec.length != 0 {
            return Some(Type::array_n(item_type, spec.length));
        }
        return Some(Type::array(item_type));
    }

    if spec.ty == "enum" {
        return Some(Type::String);
    }

    if spec.ty.is_empty() { None } else { Some(string_to_type(&spec.ty)) }
}

fn as_str(v: &serde_json::Value) -> String {
    v.as_str().expect("string").to_owned()
}

fn parse_compiled(compiled: &serde_json::Value, data: &mut TestData) {
    let result = as_str(&compiled["result"]);
    data.expected.compiled.success = result == "success";

    if let Some(v) = compiled.get("isFeatureConstant") {
        data.expected.compiled.is_feature_constant = v.as_bool().expect("bool");
    }

    if let Some(v) = compiled.get("isZoomConstant") {
        data.expected.compiled.is_zoom_constant = v.as_bool().expect("bool");
    }

    if let Some(v) = compiled.get("type") {
        data.expected.compiled.serialized_type = as_str(v);
    }

    if let Some(errors) = compiled.get("errors") {
        for error_val in errors.as_array().expect("errors array") {
            let mut error_map = ValueObject::new();
            error_map.insert("key".to_owned(), Value::String(as_str(&error_val["key"])));
            error_map.insert("error".to_owned(), Value::String(as_str(&error_val["error"])));
            data.expected.compiled.errors.push(Value::Object(error_map));
        }
    }
}

fn parse_expected(expected: &serde_json::Value, data: &mut TestData) {
    parse_compiled(&expected["compiled"], data);

    if let Some(outputs) = expected.get("outputs") {
        data.expected.outputs = json_to_value(outputs).map(without_key_paths);
    }

    // set serialized
    if let Some(serialized) = expected.get("serialized") {
        data.expected.serialized = json_to_value(serialized);
    }
}

/// `outputs` with the key path that GL JS's harness puts before each
/// evaluation error's message, such as `layers[0].paint.some-property[1]: `,
/// taken off: mln-rs's evaluation errors don't know where the expression is.
fn without_key_paths(outputs: Value) -> Value {
    let Value::Array(outputs) = outputs else { return outputs };
    let strip = |output: Value| match output {
        Value::Object(mut object) => {
            if let Some(Value::String(error)) = object.get_mut("error")
                && error.starts_with("layers[0].")
                && let Some((_, message)) = error.split_once(": ")
            {
                *error = message.to_owned();
            }
            Value::Object(object)
        }
        output => output,
    };
    Value::Array(outputs.into_iter().map(strip).collect())
}

fn parse_property_spec(property_spec: &serde_json::Value, data: &mut TestData) {
    let mut spec = PropertySpec::default();

    if let Some(v) = property_spec.get("type") {
        spec.ty = as_str(v);
    }

    if let Some(v) = property_spec.get("value") {
        spec.value = as_str(v);
    }

    if let Some(v) = property_spec.get("length") {
        spec.length = v.as_f64().expect("number") as usize;
    }

    if property_spec.get("property-type").is_some() {
        spec.is_data_driven = true;
    }

    if let Some(v) = property_spec.get("expression") {
        spec.interpolated = v.get("interpolated").and_then(serde_json::Value::as_bool) == Some(true);
        spec.expression = json_to_value(v);
    }

    data.spec = Some(spec);
}

fn convert_identifier(json: &serde_json::Value) -> Identifier {
    match json {
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Identifier::Uint(u)
            } else if let Some(i) = n.as_i64() {
                Identifier::Int(i)
            } else {
                Identifier::Double(n.as_f64().unwrap())
            }
        }
        serde_json::Value::String(s) => Identifier::String(s.clone()),
        _ => Identifier::Null,
    }
}

fn parse_inputs(inputs_value: &serde_json::Value, data: &mut TestData) -> Result<(), String> {
    for input in inputs_value.as_array().expect("inputs array") {
        let input = input.as_array().expect("input pair");

        // Parse evaluation context, zoom, pitch, bearing.
        let evaluation_context = &input[0];
        let zoom = evaluation_context.get("zoom").map(|z| z.as_f64().expect("number"));
        let pitch = evaluation_context.get("pitch").map(|p| p.as_f64().expect("number"));
        let bearing = evaluation_context.get("bearing").map(|b| b.as_f64().expect("number"));

        let heatmap_density = evaluation_context.get("heatmapDensity").map(|h| h.as_f64().expect("number"));
        let elevation = evaluation_context.get("elevation").map(|e| e.as_f64().expect("number") as f32);

        // Parse canonicalID
        let canonical = evaluation_context.get("canonicalID").map(|c| {
            let get = |k: &str| c[k].as_u64().expect("uint") as u32;
            CanonicalTileID::new(get("z") as u8, get("x"), get("y"))
        });

        // Parse availableImages
        let mut available_images = VecSet::new();
        if let Some(images) = evaluation_context.get("availableImages") {
            for image in images.as_array().expect("array") {
                available_images.insert(as_str(image));
            }
        }

        // Parse feature properties
        let mut feature = Feature::new(geo_types::Point::new(0.0, 0.0));
        let feature_object = &input[1];
        if let Some(properties) = feature_object.get("properties")
            && let Some(Value::Object(p)) = json_to_value(properties)
        {
            feature.properties = p;
        }

        if let Some(geometry) = feature_object.get("geometry") {
            feature.geometry = match geometry {
                serde_json::Value::Null => None,
                json => Some(
                    serde_json::from_value::<geojson::Geometry>(json.clone())
                        .map_err(geojson::Error::from)
                        .and_then(mln_style::feature::geojson::geometry)
                        .map_err(|e| e.to_string())?,
                ),
            };
        }

        if let Some(id) = feature_object.get("id") {
            feature.id = convert_identifier(id);
        }

        let feature_state = match feature_object.get("featureState").and_then(json_to_value) {
            Some(Value::Object(state)) => Some(state),
            _ => None,
        };

        data.inputs.push(Input {
            zoom,
            pitch,
            bearing,
            heatmap_density,
            elevation,
            feature_state,
            canonical,
            available_images,
            feature,
        });
    }
    Ok(())
}

/// The test of the `test.json` at `path`: its expression, inputs and
/// expectations.
pub(crate) fn parse_test_data(path: &Path) -> Result<TestData, String> {
    let document = read_json(path).map_err(|e| format!("Cannot parse test '{}': {e}", path.display()))?;
    let mut data = TestData {
        inputs: Vec::new(),
        global_state: match document.get("globalState").and_then(json_to_value) {
            Some(Value::Object(state)) => state,
            _ => ValueObject::new(),
        },
        expected: TestResult::default(),
        result: TestResult::default(),
        recompiled: TestResult::default(),
        spec: None,
        document: serde_json::Value::Null,
    };

    // Check that mandatory test data members are present.
    if document.get("expression").is_none() || document.get("expected").is_none() {
        return Err(format!("Test fixture '{}' does not contain required data.", path.display()));
    }

    // Parse propertySpec
    if let Some(spec) = document.get("propertySpec") {
        parse_property_spec(spec, &mut data);
    }

    // Parse expected
    parse_expected(&document["expected"], &mut data);

    // Parse inputs
    if let Some(inputs) = document.get("inputs") {
        parse_inputs(inputs, &mut data).map_err(|e| format!("Cannot load test data from '{}': {e}", path.display()))?;
    }

    data.document = document;
    Ok(data)
}

/// Pretty-printed JSON, for diff output only.
#[must_use]
pub(crate) fn to_json(value: &Value) -> String {
    serde_json::to_string_pretty(&to_display_json(value)).unwrap_or_default()
}

fn to_display_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Uint(u) => serde_json::Value::from(*u),
        Value::Int(i) => serde_json::Value::from(*i),
        Value::Double(d) => serde_json::Number::from_f64(*d)
            .map_or_else(|| serde_json::Value::String(d.to_string()), serde_json::Value::Number),
        Value::String(s) => serde_json::Value::String(s.clone()),
        Value::Array(a) => serde_json::Value::Array(a.iter().map(to_display_json).collect()),
        Value::Object(o) => serde_json::Value::Object(o.iter().map(|(k, v)| (k.clone(), to_display_json(v))).collect()),
    }
}

/// The JSON document the round trip re-parses: the serialized expression as
/// a style's JSON text writes it (ECMAScript's `JSON.stringify`, so NaN and
/// the infinities become null), read back.
#[must_use]
pub(crate) fn to_document(value: &Value) -> serde_json::Value {
    let text = mln_style::expression::value::stringify(&mln_style::expression::value::from_feature_value(value));
    serde_json::from_str(&text).expect("stringify writes valid JSON")
}

#[must_use]
pub(crate) fn compiled_to_value(compiled: &Compiled) -> Value {
    let mut compiled_object = ValueObject::new();
    compiled_object
        .insert("result".to_owned(), Value::String(if compiled.success { "success" } else { "error" }.to_owned()));
    if compiled.success {
        compiled_object.insert("isFeatureConstant".to_owned(), Value::Bool(compiled.is_feature_constant));
        compiled_object.insert("isZoomConstant".to_owned(), Value::Bool(compiled.is_zoom_constant));
        compiled_object.insert("type".to_owned(), Value::String(compiled.serialized_type.clone()));
    } else {
        compiled_object.insert("errors".to_owned(), Value::Array(compiled.errors.clone()));
    }
    Value::Object(compiled_object)
}

/// A formatted value as the tests expect it: GL JS's `Formatted` object, with
/// colors as their premultiplied channels.
fn formatted_to_value(formatted: &mln_style::expression::Formatted) -> Value {
    let optional = |value: Option<Value>| value.unwrap_or(Value::Null);
    let sections = formatted.sections.iter().map(|section| {
        let mut object = ValueObject::new();
        object.insert("text".to_owned(), Value::String(section.text.clone()));
        object.insert("scale".to_owned(), optional(section.font_scale.map(Value::Double)));
        object
            .insert("fontStack".to_owned(), optional(section.font_stack.as_ref().map(|f| Value::String(f.join(",")))));
        let color = section.text_color.map(|c| {
            let [r, g, b, a] = c.to_premultiplied();
            let channels = [("r", r), ("g", g), ("b", b), ("a", a)];
            Value::Object(channels.into_iter().map(|(k, v)| (k.to_owned(), Value::Double(f64::from(v)))).collect())
        });
        object.insert("textColor".to_owned(), optional(color));
        object.insert("image".to_owned(), optional(section.image.as_ref().map(mln_style::expression::Image::to_value)));
        let vertical_align = section.vertical_align.map(|align| Value::String(align.as_str().to_owned()));
        object.insert("verticalAlign".to_owned(), optional(vertical_align));
        Value::Object(object)
    });
    let mut result = ValueObject::new();
    result.insert("sections".to_owned(), Value::Array(sections.collect()));
    Value::Object(result)
}

/// Serializes an expression value to the JS format the tests expect; colors
/// and formatted values have their own forms.
pub(crate) fn expression_value_to_value(expr_value: &mln_style::expression::Value) -> Value {
    use mln_style::expression::value::to_feature_value;
    match expr_value {
        mln_style::expression::Value::Color(c) => {
            Value::Array(c.to_premultiplied().into_iter().map(|v| Value::Double(f64::from(v))).collect())
        }
        mln_style::expression::Value::Formatted(formatted) => formatted_to_value(formatted),
        // GL JS's ProjectionDefinition and VariableAnchorOffsetCollection
        // objects; a single projection is its name.
        mln_style::expression::Value::ProjectionDefinition(projection) => match projection.serialize() {
            Value::Array(parts) if parts.len() == 3 => {
                let mut object = ValueObject::new();
                for (key, part) in ["from", "to", "transition"].into_iter().zip(parts) {
                    object.insert(key.to_owned(), part);
                }
                Value::Object(object)
            }
            serialized => serialized,
        },
        mln_style::expression::Value::VariableAnchorOffsetCollection(collection) => {
            let mut object = ValueObject::new();
            object.insert("values".to_owned(), collection.serialize());
            Value::Object(object)
        }
        mln_style::expression::Value::NumberArray(numbers) => {
            let mut object = ValueObject::new();
            object.insert("values".to_owned(), numbers.serialize());
            Value::Object(object)
        }
        mln_style::expression::Value::ColorArray(colors) => {
            let values = colors
                .iter()
                .map(|c| {
                    let [r, g, b, a] = c.to_premultiplied();
                    let channels = [("r", r), ("g", g), ("b", b), ("a", a)];
                    Value::Object(
                        channels.into_iter().map(|(k, v)| (k.to_owned(), Value::Double(f64::from(v)))).collect(),
                    )
                })
                .collect();
            let mut object = ValueObject::new();
            object.insert("values".to_owned(), Value::Array(values));
            Value::Object(object)
        }
        mln_style::expression::Value::Array(values) => Value::Array(values.iter().map(to_feature_value).collect()),
        mln_style::expression::Value::Object(value_map) => {
            Value::Object(value_map.iter().map(|(k, v)| (k.clone(), to_feature_value(v))).collect())
        }
        v => to_feature_value(v),
    }
}

/// The errors of a parse that failed, as the tests expect them.
fn collect_errors(ctx: &ParsingContext, result: &mut TestResult) {
    for parsing_error in ctx.errors() {
        let mut error_map = ValueObject::new();
        error_map.insert("key".to_owned(), Value::String(parsing_error.key));
        error_map.insert("error".to_owned(), Value::String(parsing_error.message));
        result.compiled.errors.push(Value::Object(error_map));
    }
}

pub(crate) fn parse_expression(
    value: &serde_json::Value,
    spec: Option<&PropertySpec>,
    result: &mut TestResult,
) -> Option<Expr> {
    let expected = spec.and_then(to_expression_type);
    let functions = Functions::with_builtins();
    let mut ctx = match &expected {
        Some(t) => ParsingContext::with_expected(&functions, t.clone()),
        None => ParsingContext::new(&functions),
    };
    let convertible = Convertible::from(value);
    let parsed;
    if spec.is_some_and(|spec| spec.ty == "filter") {
        // A layer filter: an expression that may use zoom outside a curve.
        parsed = ctx.parse_expression(&convertible, None);
        collect_errors(&ctx, result);
    } else if value.is_object()
        && let Some(expected) = &expected
    {
        let mut error = mln_style::conversion::Error::default();
        let interpolated = spec.is_some_and(|spec| spec.interpolated);
        parsed = mln_style::property::function::parse_function(
            &convertible,
            expected,
            interpolated,
            false,
            &functions,
            &mut error,
        );
        // TODO: should the error message be checked for function conversion?
    } else {
        parsed = ctx.parse_layer_property_expression(&convertible);
        collect_errors(&ctx, result);
    }

    result.expression = json_to_value(value);
    result.compiled.success = parsed.is_some();
    if let Some(p) = &parsed {
        result.compiled.is_feature_constant = !p.has(Dependency::FEATURE);
        result.compiled.is_zoom_constant = !p.has(Dependency::ZOOM);
        result.compiled.serialized_type = type_::to_string(&p.ty());
        result.serialized = Some(p.serialize());
    }
    parsed
}
