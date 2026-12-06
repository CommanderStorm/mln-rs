use std::borrow::Cow;

use crate::color::Color;
use crate::conversion::Convertible;
use crate::expression::formatted::{Formatted, FormattedSection};
use crate::expression::functions::builtin::read_feature;
use crate::expression::image::Image;
use crate::expression::parse::{ParseResult, ParsingContext};
use crate::expression::type_::Type;
use crate::expression::value::{Value, from_feature_value_ref, stringify, to_string};
use crate::expression::{EvalResult, EvaluationContext, EvaluationError, EvaluationResult, Expr, Node};
use crate::feature::{Value as FeatureValue, ValueObject, ValueRef as FeatureValueRef};
use crate::padding::Padding;
use crate::string::to_string_double;
use crate::types::{
    AnchorOffsetPair, ColorArray, NumberArray, ProjectionDefinition, SymbolAnchorType, VariableAnchorOffsetCollection,
    projection_type_from_name,
};

type CoerceFunction = fn(&Value) -> EvaluationResult;

fn to_boolean(v: &Value) -> bool {
    match v {
        Value::Number(f) => *f != 0.0,
        Value::String(s) => !s.is_empty(),
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::Image(i) => i.is_available(),
        _ => true,
    }
}

fn feature_to_boolean(v: Option<FeatureValueRef<'_>>) -> bool {
    match v {
        None | Some(FeatureValueRef::Null) => false,
        Some(FeatureValueRef::Bool(b)) => b,
        Some(FeatureValueRef::Double(f)) => f != 0.0,
        Some(FeatureValueRef::Int(n)) => n != 0,
        Some(FeatureValueRef::Uint(n)) => n != 0,
        Some(FeatureValueRef::String(s)) => !s.is_empty(),
        Some(FeatureValueRef::Array(_) | FeatureValueRef::Object(_)) => true,
    }
}

fn feature_to_string(v: Option<FeatureValueRef<'_>>) -> Cow<'static, str> {
    match v {
        None | Some(FeatureValueRef::Null) => Cow::Borrowed(""),
        Some(FeatureValueRef::Bool(b)) => Cow::Borrowed(if b { "true" } else { "false" }),
        Some(FeatureValueRef::String(s)) => Cow::Owned(s.to_owned()),
        Some(FeatureValueRef::Double(n)) => Cow::Owned(to_string_double(n)),
        Some(FeatureValueRef::Int(n)) => Cow::Owned(to_string_double(n as f64)),
        Some(FeatureValueRef::Uint(n)) => Cow::Owned(to_string_double(n as f64)),
        Some(v) => Cow::Owned(to_string(&from_feature_value_ref(v))),
    }
}

/// A string as a number: what ECMAScript's `ToNumber` reads gives the same
/// value, except `0x`, `0o` and `0b` literals above `u64::MAX`, and the extras
/// Rust's `str::parse` reads, such as `inf`, are accepted too. Anything else
/// is NaN.
fn string_to_number(s: &str) -> f64 {
    let s = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let radix = match s.get(..2) {
        _ if s.is_empty() => return 0.0,
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => return s.parse().unwrap_or(f64::NAN),
    };
    u64::from_str_radix(&s[2..], radix).map_or(f64::NAN, |n| n as f64)
}

fn try_to_number(v: &Value) -> Option<f64> {
    let result = match v {
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(f) => Some(*f),
        Value::String(s) => Some(string_to_number(s)),
        _ => None,
    };
    result.filter(|r| !r.is_nan())
}

fn feature_to_number(v: Option<FeatureValueRef<'_>>) -> Option<f64> {
    let result = match v {
        None | Some(FeatureValueRef::Null) => Some(0.0),
        Some(FeatureValueRef::Bool(b)) => Some(f64::from(u8::from(b))),
        Some(FeatureValueRef::Double(f)) => Some(f),
        Some(FeatureValueRef::Int(n)) => Some(n as f64),
        Some(FeatureValueRef::Uint(n)) => Some(n as f64),
        Some(FeatureValueRef::String(s)) => Some(string_to_number(s)),
        Some(FeatureValueRef::Array(_) | FeatureValueRef::Object(_)) => None,
    };
    result.filter(|r| !r.is_nan())
}

/// The style spec's `to-number` of one value: null and booleans convert, and
/// a value that gives NaN, or isn't a string, number, boolean or null, fails.
///
/// The style spec defines `to-number` on a string as ECMAScript's `ToNumber`
/// (<https://maplibre.org/maplibre-style-spec/expressions/#to-number>,
/// <https://tc39.es/ecma262/#sec-tonumber-applied-to-the-string-type>). As a
/// consumer of styles rather than a validator, this reads a superset of it.
fn to_number(v: &Value) -> EvalResult<f64> {
    try_to_number(v).ok_or_else(|| EvaluationError::new(format!("Could not convert {} to number.", stringify(v))))
}

fn try_rgba(r: f64, g: f64, b: f64, a: f64) -> Option<Color> {
    if [r, g, b].iter().all(|c| (0.0..=255.0).contains(c)) && (0.0..=1.0).contains(&a) {
        Some(Color::from_straight([r / 255.0, g / 255.0, b / 255.0], a))
    } else {
        None
    }
}

fn try_to_color(color_value: &Value) -> Option<Color> {
    match color_value {
        Value::Color(color) => Some(*color),
        Value::String(color_string) => Color::parse(color_string),
        Value::Array(components) => match components.as_slice() {
            [Value::Number(r), Value::Number(g), Value::Number(b)] => try_rgba(*r, *g, *b, 1.0),
            [Value::Number(r), Value::Number(g), Value::Number(b), Value::Number(a)] => try_rgba(*r, *g, *b, *a),
            _ => None,
        },
        _ => None,
    }
}

fn feature_to_color(v: Option<FeatureValueRef<'_>>) -> Option<Color> {
    match v {
        Some(FeatureValueRef::String(s)) => Color::parse(s),
        Some(FeatureValueRef::Array(components)) => {
            let num = |item: &FeatureValue| match *item {
                FeatureValue::Double(f) => Some(f),
                FeatureValue::Int(n) => Some(n as f64),
                FeatureValue::Uint(n) => Some(n as f64),
                _ => None,
            };
            match components {
                [r, g, b] => try_rgba(num(r)?, num(g)?, num(b)?, 1.0),
                [r, g, b, a] => try_rgba(num(r)?, num(g)?, num(b)?, num(a)?),
                _ => None,
            }
        }
        _ => None,
    }
}

fn to_color(color_value: &Value) -> EvalResult<Color> {
    match color_value {
        Value::Color(color) => Ok(*color),
        Value::String(color_string) => match Color::parse(color_string) {
            Some(result) => Ok(result),
            None => Err(EvaluationError::new(format!("Could not parse color from value '{color_string}'"))),
        },
        Value::Array(components) => match components.as_slice() {
            [Value::Number(r), Value::Number(g), Value::Number(b)] => rgba(*r, *g, *b, 1.0),
            [Value::Number(r), Value::Number(g), Value::Number(b), Value::Number(a)] => rgba(*r, *g, *b, *a),
            _ => Err(EvaluationError::new(format!(
                "Invalid rgba value {}: expected an array containing either three or four numeric values.",
                stringify(color_value)
            ))),
        },
        _ => Err(EvaluationError::new(format!("Could not parse color from value '{}'", stringify(color_value)))),
    }
}

/// A padding from 1 to 4 values, in CSS order, or `None` for any other count.
fn padding_from_span(values: &[f32]) -> Option<Padding> {
    match *values {
        [all] => Some(Padding::new(all, all, all, all)),
        [vertical, horizontal] => Some(Padding::new(vertical, horizontal, vertical, horizontal)),
        [top, horizontal, bottom] => Some(Padding::new(top, horizontal, bottom, horizontal)),
        [top, right, bottom, left] => Some(Padding::new(top, right, bottom, left)),
        _ => None,
    }
}

fn to_projection_definition(value: &Value) -> EvaluationResult {
    let error =
        || Err(EvaluationError::new(format!("Could not parse projectionDefinition from value '{}'", stringify(value))));
    match value {
        Value::ProjectionDefinition(projection) => Ok(Value::ProjectionDefinition(*projection)),
        Value::String(name) => match projection_type_from_name(name) {
            Some(ty) => Ok(Value::ProjectionDefinition(ProjectionDefinition::new(ty))),
            None => error(),
        },
        Value::Array(components) => {
            if let [Value::String(from), Value::String(to), Value::Number(transition)] = components.as_slice()
                && let (Some(from), Some(to)) = (projection_type_from_name(from), projection_type_from_name(to))
            {
                return Ok(Value::ProjectionDefinition(ProjectionDefinition::between(from, to, *transition)));
            }
            error()
        }
        _ => error(),
    }
}

fn unquoted(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(s) => Cow::Borrowed(s),
        _ => Cow::Owned(stringify(value)),
    }
}

fn to_number_array(value: &Value) -> EvaluationResult {
    let error = || Err(EvaluationError::new(format!("Could not parse numberArray from value '{}'", unquoted(value))));
    match value {
        Value::NumberArray(numbers) => Ok(Value::NumberArray(numbers.clone())),
        Value::Number(number) => Ok(Value::NumberArray(NumberArray::new(vec![*number as f32]))),
        Value::Array(components) => {
            let Some(numbers) = components.iter().map(|c| c.as_number().map(|n| n as f32)).collect::<Option<Vec<_>>>()
            else {
                return error();
            };
            Ok(Value::NumberArray(NumberArray::new(numbers)))
        }
        _ => error(),
    }
}

fn to_color_array(value: &Value) -> EvaluationResult {
    let error = || Err(EvaluationError::new(format!("Could not parse colorArray from value '{}'", unquoted(value))));
    match value {
        Value::ColorArray(colors) => Ok(Value::ColorArray(colors.clone())),
        Value::Color(color) => Ok(Value::ColorArray(ColorArray::new(vec![*color]))),
        Value::String(color_string) => match Color::parse(color_string) {
            Some(color) => Ok(Value::ColorArray(ColorArray::new(vec![color]))),
            None => error(),
        },
        Value::Array(components) => {
            let mut colors = Vec::with_capacity(components.len());
            for item in components {
                let color = match item {
                    Value::Color(color) => Some(*color),
                    Value::String(s) => Color::parse(s),
                    _ => None,
                };
                let Some(color) = color else {
                    return error();
                };
                colors.push(color);
            }
            Ok(Value::ColorArray(ColorArray::new(colors)))
        }
        _ => error(),
    }
}

fn to_padding(padding_value: &Value) -> EvaluationResult {
    match padding_value {
        Value::Padding(padding) => Ok(Value::Padding(*padding)),
        Value::Array(components) => {
            let components_as_floats: Option<Vec<f32>> =
                components.iter().map(|c| c.as_number().map(|n| n as f32)).collect();
            if let Some(padding) = components_as_floats.as_deref().and_then(padding_from_span) {
                Ok(Value::Padding(padding))
            } else {
                Err(EvaluationError::new(format!(
                    "Invalid padding value {}: expected an array containing from one to four numeric values.",
                    stringify(padding_value)
                )))
            }
        }
        Value::Number(number) => {
            let v = *number as f32;
            Ok(Value::Padding(Padding::new(v, v, v, v)))
        }
        _ => Err(EvaluationError::new(format!("Could not parse padding from value '{}'", stringify(padding_value)))),
    }
}

fn to_variable_anchor_offset(value: &Value) -> EvaluationResult {
    match value {
        Value::VariableAnchorOffsetCollection(anchor_offset) => {
            Ok(Value::VariableAnchorOffsetCollection(anchor_offset.clone()))
        }
        Value::Array(components) => {
            let components_value = || stringify(&Value::Array(components.clone()));
            if components.len() % 2 != 0 {
                return Err(EvaluationError::new(format!(
                    "Invalid variableAnchorOffset value {}: expected an array containing an even number of values.",
                    components_value()
                )));
            }

            let mut anchor_offsets = Vec::new();
            let mut i = 0;
            while i < components.len() {
                let anchor_type_value = &components[i];
                let offset_array = &components[i + 1];

                let (Value::String(anchor_type_string), Value::Array(offset)) = (anchor_type_value, offset_array)
                else {
                    return Err(EvaluationError::new(format!(
                        "Invalid variableAnchorOffset value {}: expected a string value as the first and an array with two elements as the second element of each pair.",
                        components_value()
                    )));
                };
                let [Value::Number(x), Value::Number(y)] = offset.as_slice() else {
                    return Err(EvaluationError::new(format!(
                        "Invalid variableAnchorOffset value {}: expected a string value as the first and an array with two elements as the second element of each pair.",
                        components_value()
                    )));
                };

                let Ok(anchor) = anchor_type_string.parse::<SymbolAnchorType>() else {
                    return Err(EvaluationError::new(format!(
                        "Invalid variableAnchorOffsetCollection value {}: unknown anchor type '{}'",
                        components_value(),
                        anchor_type_string
                    )));
                };

                anchor_offsets.push(AnchorOffsetPair::new(anchor, [*x as f32, *y as f32]));
                i += 2;
            }

            Ok(Value::VariableAnchorOffsetCollection(VariableAnchorOffsetCollection::new(anchor_offsets)))
        }
        _ => Err(EvaluationError::new(format!("Could not parse variableAnchorOffset from '{}'", stringify(value)))),
    }
}

fn to_formatted(formatted_value: &Value) -> Value {
    Value::Formatted(Formatted::from_plain(&to_string(formatted_value)))
}

fn to_image(image_value: &Value) -> Value {
    Value::Image(Image::new(to_string(image_value)))
}

fn to_string_value(value: &Value) -> Value {
    Value::String(to_string(value))
}

fn coerce_function(t: &Type) -> CoerceFunction {
    match t {
        Type::Boolean => |v| Ok(Value::Bool(to_boolean(v))),
        Type::Color => |v| to_color(v).map(Value::Color),
        Type::NumberArray => to_number_array,
        Type::ColorArray => to_color_array,
        Type::Padding => to_padding,
        Type::ProjectionDefinition => to_projection_definition,
        Type::VariableAnchorOffsetCollection => to_variable_anchor_offset,
        Type::Number => |v| to_number(v).map(Value::Number),
        Type::String => |v| Ok(to_string_value(v)),
        Type::Formatted => |v| Ok(to_formatted(v)),
        Type::Image => |v| Ok(to_image(v)),
        _ => {
            debug_assert!(false, "no coercion to {t}");
            |v| Ok(to_string_value(v))
        }
    }
}

/// `["to-number", ...]` and the other coercions, explicit or inserted by
/// the parser: the first input that converts, or the last one's error.
#[derive(Clone, PartialEq, mln_wire::Wire)]
pub(crate) struct Coercion {
    ty: Type,
    inputs: Box<[Expr]>,
}

impl Coercion {
    pub(crate) fn new_expr(ty: Type, inputs: Vec<Expr>) -> Expr {
        assert!(!inputs.is_empty(), "Coercion without inputs");
        // A coercion to an image adds no image dependency: only an `image`
        // expression reads the available images.
        Expr::new(Node::Coercion(Box::new(Coercion { ty, inputs: inputs.into() })))
    }

    pub(crate) fn ty(&self) -> &Type {
        &self.ty
    }

    pub(crate) fn inputs(&self) -> &[Expr] {
        &self.inputs
    }

    pub(crate) fn parse(value: &Convertible<'_>, ctx: &mut ParsingContext) -> ParseResult {
        let length = value.array_length();

        if length < 2 {
            ctx.error("Expected at least one argument.".to_owned());
            return None;
        }

        let op = value.array_member(0).to_string();
        let ty = match op.as_deref() {
            Some("to-boolean") => Type::Boolean,
            Some("to-color") => Type::Color,
            Some("to-padding") => Type::Padding,
            Some("to-number") => Type::Number,
            Some("to-string") => Type::String,
            _ => {
                ctx.error(format!("Unknown coercion {}.", op.as_deref().unwrap_or_default()));
                return None;
            }
        };

        if (ty == Type::Boolean || ty == Type::String || ty == Type::Formatted || ty == Type::Image) && length != 2 {
            ctx.error("Expected one argument.".to_owned());
            return None;
        }

        // Special form for error-coalescing coercion expressions "to-number",
        // "to-color", "to-padding". Since these coercions can fail at
        // runtime, they accept multiple arguments, only evaluating one at a
        // time until one succeeds.
        let mut parsed = Vec::with_capacity(length - 1);
        for i in 1..length {
            let input = ctx.parse(&value.array_member(i), i, Some(Type::Value), None)?;
            parsed.push(input);
        }

        Some(Coercion::new_expr(ty, parsed))
    }

    /// Converts each input's value with `coerce` until one converts.
    fn coerce<T>(&self, params: &EvaluationContext<'_>, coerce: impl Fn(&Value) -> EvalResult<T>) -> EvalResult<T> {
        let Some((last, rest)) = self.inputs.split_last() else {
            return Err(EvaluationError::new("Coercion without inputs".to_owned()));
        };
        for input in rest {
            let value = input.evaluate_ref(params)?;
            if let Ok(coerced) = coerce(&value) {
                return Ok(coerced);
            }
        }
        let value = last.evaluate_ref(params)?;
        coerce(&value)
    }

    /// Converts each input without formatting discarded errors on fallback
    /// inputs, reading feature/state properties directly when possible.
    fn coerce_fast<T>(
        &self,
        params: &EvaluationContext<'_>,
        try_feature: impl Fn(Option<FeatureValueRef<'_>>) -> Option<T>,
        try_value: impl Fn(&Value) -> Option<T>,
        coerce_last: impl Fn(&Value) -> EvalResult<T>,
    ) -> EvalResult<T> {
        let Some((last, rest)) = self.inputs.split_last() else {
            return Err(EvaluationError::new("Coercion without inputs".to_owned()));
        };
        for input in rest {
            if let Some(read) = read_feature(input, params, &try_feature) {
                if let Some(coerced) = read? {
                    return Ok(coerced);
                }
                continue;
            }
            let value = input.evaluate_ref(params)?;
            if let Some(coerced) = try_value(&value) {
                return Ok(coerced);
            }
        }
        if let Some(read) = read_feature(last, params, |v| match try_feature(v) {
            Some(coerced) => Ok(coerced),
            None => coerce_last(&v.map_or(Value::Null, from_feature_value_ref)),
        }) {
            return read?;
        }
        let value = last.evaluate_ref(params)?;
        coerce_last(&value)
    }

    fn eval_str_inner<'e>(&'e self, params: &EvaluationContext<'_>) -> EvalResult<Cow<'e, str>> {
        // The input of a string coercion that is already a string is
        // borrowed, not converted.
        let Some(input) = self.inputs.first() else {
            return Err(EvaluationError::new("Coercion without inputs".to_owned()));
        };
        if input.has_type(&Type::String) {
            return input.eval_str(params);
        }
        if let Some(read) = read_feature(input, params, feature_to_string) {
            return read;
        }
        if let Some(literal) = input.literal_value() {
            return Ok(Cow::Owned(to_string(literal)));
        }
        match input.evaluate(params)? {
            Value::String(s) => Ok(Cow::Owned(s)),
            other => Ok(Cow::Owned(to_string(&other))),
        }
    }

    pub(crate) fn evaluate(&self, params: &EvaluationContext<'_>) -> EvaluationResult {
        match self.ty {
            Type::Number => self.eval_num(params).map(Value::Number),
            Type::Boolean => self.eval_bool(params).map(Value::Bool),
            Type::Color => self.eval_color(params).map(Value::Color),
            Type::String => self.eval_str_inner(params).map(|s| Value::String(s.into_owned())),
            Type::Formatted => self.eval_str_inner(params).map(|s| {
                Value::Formatted(Formatted::new(vec![FormattedSection::new(s.into_owned(), None, None, None)]))
            }),
            Type::Image => self.eval_str_inner(params).map(|s| Value::Image(Image::new(s.into_owned()))),
            _ => self.coerce(params, coerce_function(&self.ty)),
        }
    }

    pub(crate) fn eval_num(&self, params: &EvaluationContext<'_>) -> EvalResult<f64> {
        debug_assert_eq!(self.ty, Type::Number);
        self.coerce_fast(params, feature_to_number, try_to_number, to_number)
    }

    pub(crate) fn eval_bool(&self, params: &EvaluationContext<'_>) -> EvalResult<bool> {
        debug_assert_eq!(self.ty, Type::Boolean);
        let Some(input) = self.inputs.first() else {
            return Err(EvaluationError::new("Coercion without inputs".to_owned()));
        };
        if let Some(read) = read_feature(input, params, feature_to_boolean) {
            return read;
        }
        let value = input.evaluate_ref(params)?;
        Ok(to_boolean(&value))
    }

    pub(crate) fn eval_str<'e>(&'e self, params: &EvaluationContext<'_>) -> EvalResult<Cow<'e, str>> {
        debug_assert_eq!(self.ty, Type::String);
        self.eval_str_inner(params)
    }

    pub(crate) fn eval_color(&self, params: &EvaluationContext<'_>) -> EvalResult<Color> {
        debug_assert_eq!(self.ty, Type::Color);
        self.coerce_fast(params, feature_to_color, try_to_color, to_color)
    }

    pub(crate) fn serialize(&self) -> FeatureValue {
        match &self.ty {
            Type::Formatted => {
                // Since there's no explicit "to-formatted" coercion, the only
                // coercions should be created by string expressions that get
                // implicitly coerced to "formatted".
                FeatureValue::Array(vec![
                    FeatureValue::String("format".to_owned()),
                    self.inputs[0].serialize(),
                    FeatureValue::Object(ValueObject::new()),
                ])
            }
            // There is no "to-image" either, and `["image", input]` would
            // parse back to an image expression that asserts a string and
            // checks availability, where the coercion takes any value. The
            // parser makes the coercion implicitly where an image is expected
            // and the input is a string or a value, so the input alone parses
            // back to it. Later inputs never matter, since `to_image` can't
            // fail.
            Type::Image => self.inputs[0].serialize(),
            // There is no coercion operator to these types either. The parser
            // makes the coercion implicitly where one is expected and the
            // input is an array or a value (or a string, for a projection
            // definition), so the input alone parses back to it.
            Type::ProjectionDefinition
            | Type::VariableAnchorOffsetCollection
            | Type::NumberArray
            | Type::ColorArray
                if self.inputs.len() == 1 =>
            {
                self.inputs[0].serialize()
            }
            _ => {
                let mut serialized = vec![FeatureValue::String(self.operator().to_owned())];
                serialized.extend(self.inputs.iter().map(Expr::serialize));
                FeatureValue::Array(serialized)
            }
        }
    }

    pub(crate) fn operator(&self) -> &'static str {
        match &self.ty {
            Type::Boolean => "to-boolean",
            Type::Color => "to-color",
            Type::NumberArray => "to-number-array",
            Type::ColorArray => "to-color-array",
            Type::Padding => "to-padding",
            Type::ProjectionDefinition => "to-projection-definition",
            Type::Number => "to-number",
            Type::String => "to-string",
            Type::VariableAnchorOffsetCollection => "to-variableanchoroffset",
            _ => {
                debug_assert!(false);
                ""
            }
        }
    }
}

fn stringify_color(r: f64, g: f64, b: f64, a: f64) -> String {
    [r, g, b, a].map(to_string_double).join(", ")
}

pub(crate) fn rgba(r: f64, g: f64, b: f64, a: f64) -> EvalResult<Color> {
    // NaN is in neither range.
    if ![r, g, b].iter().all(|c| (0.0..=255.0).contains(c)) {
        return Err(EvaluationError::new(format!(
            "Invalid rgba value [{}]: 'r', 'g', and 'b' must be between 0 and 255.",
            stringify_color(r, g, b, a)
        )));
    }
    if !(0.0..=1.0).contains(&a) {
        return Err(EvaluationError::new(format!(
            "Invalid rgba value [{}]: 'a' must be between 0 and 1.",
            stringify_color(r, g, b, a)
        )));
    }
    Ok(Color::from_straight([r / 255.0, g / 255.0, b / 255.0], a))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strings `ToNumber` reads, with the values it gives.
    #[test]
    fn strings_convert_as_to_number() {
        let cases = [
            ("12", 12.0),
            (" \t\n\u{a0}\u{feff}\u{3000}-1.5e3\u{2028} ", -1500.0),
            ("", 0.0),
            ("  ", 0.0),
            ("+.5", 0.5),
            ("5.", 5.0),
            ("1e400", f64::INFINITY),
            ("-1e-400", -0.0),
            ("Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
            ("0x1F", 31.0),
            ("0o17", 15.0),
            ("0B101", 5.0),
            ("0xFFFFFFFFFFFFFFFF", 2f64.powi(64)),
            ("\u{feff}1", 1.0),
        ];
        for (s, expected) in cases {
            let n = string_to_number(s);
            assert!(n == expected && n.is_sign_negative() == expected.is_sign_negative(), "{s:?}: {n}");
        }
        for nan in ["12px", "50 mph", "1e", ".", "+", "-0x10", "0x", "0xg", "0b2", "NaN", "1_000"] {
            assert!(string_to_number(nan).is_nan(), "{nan:?}");
        }
    }

    /// Strings `ToNumber` rejects but `str::parse` reads, which are
    /// accepted.
    #[test]
    fn strings_beyond_to_number_are_accepted() {
        let cases = [("inf", f64::INFINITY), ("-INFINITY", f64::NEG_INFINITY), ("\u{85}1", 1.0)];
        for (s, expected) in cases {
            assert_eq!(string_to_number(s), expected, "{s:?}");
        }
    }

    #[test]
    fn values_convert_as_to_number() {
        let number = |v: Value| to_number(&v).ok();
        assert_eq!(number(Value::Null), Some(0.0));
        assert_eq!(number(Value::Bool(true)), Some(1.0));
        assert_eq!(number(Value::Bool(false)), Some(0.0));
        assert_eq!(number(Value::String("0x10".into())), Some(16.0));
        assert_eq!(number(Value::String("12px".into())), None);
        assert_eq!(number(Value::String("nan".into())), None);
        assert_eq!(number(Value::Number(f64::NAN)), None);
        assert_eq!(number(Value::Array(vec![Value::Number(1.0)])), None);
    }
}
