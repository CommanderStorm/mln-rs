use std::sync::Arc;

use crate::conversion::{Converter, Convertible, Error, convert};
use crate::expression::{Dependency, Functions, ParsingContext, ValueConverter, is_expression};
use crate::property::expression::PropertyExpression;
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

    let mut default_value = None;
    let parsed = if is_expression(value, functions) {
        let mut ctx = ParsingContext::with_expected(functions, T::expression_type());
        let parsed = ctx.parse_layer_property_expression(value);
        if parsed.is_none() {
            error.message = ctx.combined_errors();
        }
        parsed?
    } else if value.is_object() {
        if let Some(default) = value.object_member("default") {
            let Some(default) = convert::<T>(&default, error) else {
                error.message = format!(r#"wrong type for "default": {}"#, error.message);
                return None;
            };
            default_value = Some(default);
        }
        parse_function(value, &T::expression_type(), interpolated, convert_tokens, functions, error)?
    } else if let Some(string) = value.to_string().filter(|s| convert_tokens && has_tokens(s)) {
        parse_converted(&token_string_expression(&string), &T::expression_type(), functions, error)?
    } else {
        return Some(PropertyValue::Constant(convert::<T>(value, error)?));
    };
    let expression = PropertyExpression::<T>::from_expr(parsed).with_default(default_value);
    if !allow_data_expressions && !expression.is_feature_constant() {
        error.message = "data expressions not supported".to_owned();
        None
    } else if !expression.is_feature_constant()
        || !expression.is_zoom_constant()
        || !expression.is_runtime_constant()
        || expression.dependencies().intersects(Dependency::ELEVATION)
    {
        Some(PropertyValue::Expression(expression))
    } else if let Some(literal) = expression.expression().literal_value() {
        // A literal with no value as `T`, such as NaN, stays an expression,
        // which evaluates to the property's default.
        Some(T::from_expression_value(literal).map_or(PropertyValue::Expression(expression), PropertyValue::Constant))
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

#[cfg(test)]
#[path = "convert_test.rs"]
mod tests;
