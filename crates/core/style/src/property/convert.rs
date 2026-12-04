use std::sync::Arc;

use crate::conversion::{Converter, Convertible, Error, convert};
use crate::expression::type_::Type;
use crate::expression::{Dependency, Functions, ParsingContext, Value, ValueConverter, is_expression};
use crate::property::expression::{PropertyExpression, PropertyExpressionBase};
use crate::property::function::{has_tokens, parse_converted, parse_function, token_string_expression};
use crate::property::value::PropertyValue;

/// Converts a property's value: a constant, an expression, or a legacy
/// function or (with `convert_tokens`) `{token}` string, which become the
/// expressions they stand for. Expressions parse against `functions`.
pub fn convert_property_value<T>(
    value: &Convertible<'_>,
    error: &mut Error,
    allow_data_expressions: bool,
    convert_tokens: bool,
    interpolated: bool,
    functions: &Arc<Functions>,
) -> Option<PropertyValue<T>>
where
    T: Converter + ValueConverter + Clone,
{
    if value.is_undefined() {
        return Some(PropertyValue::Undefined);
    }
    let options = ParseOptions { allow_data_expressions, convert_tokens, interpolated };
    let convert_default =
        |value: &Convertible<'_>, error: &mut Error| convert::<T>(value, error).map(|d| d.to_expression_value());
    match parse_property_value(value, T::expression_type, convert_default, options, functions, error)? {
        Parsed::Constant => Some(PropertyValue::Constant(convert::<T>(value, error)?)),
        Parsed::Expression(base, default_value) => {
            let expression = PropertyExpression::from_parts(base, default_value);
            // A literal with no value as `T`, such as NaN, stays an expression,
            // which evaluates to the property's default.
            let constant = expression.expression().literal_value().and_then(T::from_expression_value);
            Some(constant.map_or(PropertyValue::Expression(expression), PropertyValue::Constant))
        }
    }
}

#[derive(Clone, Copy)]
struct ParseOptions {
    allow_data_expressions: bool,
    convert_tokens: bool,
    interpolated: bool,
}

/// A property's value as [`parse_property_value`] leaves it for
/// [`convert_property_value`] to give its type.
enum Parsed {
    /// A constant, to convert to the property's type.
    Constant,
    /// An expression, a literal if it's constant, and a legacy function's
    /// `default`.
    Expression(PropertyExpressionBase, Option<Value>),
}

/// The part of [`convert_property_value`] that doesn't depend on the
/// property's type, compiled once rather than for each type.
fn parse_property_value(
    value: &Convertible<'_>,
    expected: fn() -> Type,
    convert_default: fn(&Convertible<'_>, &mut Error) -> Option<Value>,
    options: ParseOptions,
    functions: &Arc<Functions>,
    error: &mut Error,
) -> Option<Parsed> {
    let mut default_value = None;
    let parsed = if is_expression(value, functions) {
        let mut ctx = ParsingContext::with_expected(functions, expected());
        let parsed = ctx.parse_layer_property_expression(value);
        if parsed.is_none() {
            error.message = ctx.combined_errors();
        }
        parsed?
    } else if value.is_object() {
        if let Some(default) = value.object_member("default") {
            let Some(default) = convert_default(&default, error) else {
                error.message = format!(r#"wrong type for "default": {}"#, error.message);
                return None;
            };
            default_value = Some(default);
        }
        parse_function(value, &expected(), options.interpolated, options.convert_tokens, functions, error)?
    } else if let Some(string) = value.to_string().filter(|s| options.convert_tokens && has_tokens(s)) {
        parse_converted(&token_string_expression(&string), &expected(), functions, error)?
    } else {
        return Some(Parsed::Constant);
    };
    let base = PropertyExpressionBase::new(Arc::new(parsed));
    if !options.allow_data_expressions && !base.is_feature_constant() {
        error.message = "data expressions not supported".to_owned();
        None
    } else if !base.is_feature_constant()
        || !base.is_zoom_constant()
        || !base.is_runtime_constant()
        || base.dependencies().intersects(Dependency::ELEVATION)
        || base.expression().literal_value().is_some()
    {
        Some(Parsed::Expression(base, default_value))
    } else {
        debug_assert!(false, "expected a literal expression");
        error.message = "expected a literal expression".to_owned();
        None
    }
}

/// Fails for a value of `dependencies` that reads `["elevation"]` in a
/// property that doesn't `allow` it, which has no elevation to give it.
pub(crate) fn check_elevation(dependencies: Dependency, allow: bool) -> Result<(), Error> {
    if !allow && dependencies.intersects(Dependency::ELEVATION) {
        return Err(Error::new(r#""elevation" expressions not supported"#));
    }
    Ok(())
}

/// Fails for a value of `dependencies` that reads camera state in a property
/// that doesn't `allow` it (layout properties, cross-faded properties, or
/// feature-dependent expressions).
pub(crate) fn check_camera(dependencies: Dependency, allow: bool) -> Result<(), Error> {
    if !allow && dependencies.intersects(Dependency::CAMERA) {
        return Err(Error::new("camera expressions are only supported in non-data-driven paint properties"));
    }
    Ok(())
}

/// Fails for a value of `dependencies` that reads tile state in a property
/// that doesn't evaluate per tile.
pub(crate) fn check_tile(dependencies: Dependency, allow: bool) -> Result<(), Error> {
    if !allow && dependencies.intersects(Dependency::TILE) {
        return Err(Error::new("tile expressions not supported"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "convert_test.rs"]
mod tests;
