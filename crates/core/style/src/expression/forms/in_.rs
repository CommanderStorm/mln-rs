// The module is `in_` because `in` is a Rust keyword.

use crate::conversion::Convertible;
use crate::expression::functions::builtin::{feature_value_eq, feature_value_type_name, read_feature, value_type_name};
use crate::expression::parse::{ParseResult, ParsingContext};
use crate::expression::type_::{self, Type};
use crate::expression::value::{Value, to_string};
use crate::expression::{EvalResult, EvaluationContext, EvaluationError, Expr, Node};
use crate::feature::ValueRef as FeatureValueRef;
use crate::string::to_string_double;

fn is_comparable_type(t: &Type) -> bool {
    *t == Type::Boolean || *t == Type::String || *t == Type::Number || *t == Type::Null || *t == Type::Value
}

fn is_searchable_type(t: &Type) -> bool {
    *t == Type::String || t.is_array() || *t == Type::Null || *t == Type::Value
}

fn invalid_needle(found: &str) -> EvaluationError {
    EvaluationError::new(format!(
        "Expected first argument to be of type boolean, string, number or null, but found {found} instead."
    ))
}

fn invalid_haystack(found: &str) -> EvaluationError {
    EvaluationError::new(format!("Expected second argument to be of type array or string, but found {found} instead."))
}

/// `["in", needle, haystack]`.
#[derive(Clone, PartialEq, mln_wire::Wire)]
pub(crate) struct In {
    needle: Expr,
    haystack: Expr,
}

impl In {
    pub(crate) fn parse(value: &Convertible<'_>, ctx: &mut ParsingContext) -> ParseResult {
        debug_assert!(value.is_array());

        let length = value.array_length();
        if length != 3 {
            ctx.error(format!("Expected 2 arguments, but found {} instead.", length - 1));
            return None;
        }

        let needle = ctx.parse(&value.array_member(1), 1, Some(Type::Value), None)?;
        let haystack = ctx.parse(&value.array_member(2), 2, Some(Type::Value), None)?;

        let needle_type = needle.ty();
        let haystack_type = haystack.ty();

        if !is_comparable_type(&needle_type) {
            ctx.error(format!(
                "Expected first argument to be of type boolean, string, number or null, but found {} instead",
                type_::to_string(&needle_type)
            ));
            return None;
        }

        if !is_searchable_type(&haystack_type) {
            ctx.error(format!(
                "Expected second argument to be of type array or string, but found {} instead.",
                type_::to_string(&haystack_type)
            ));
            return None;
        }
        Some(Expr::new(Node::In(Box::new(In { needle, haystack }))))
    }

    pub(crate) fn eval_bool(&self, params: &EvaluationContext<'_>) -> EvalResult<bool> {
        let evaluated_haystack = self.haystack.evaluate_ref(params)?;

        if let Some(read) = read_feature(&self.needle, params, |needle| {
            if matches!(needle, Some(FeatureValueRef::Array(_) | FeatureValueRef::Object(_))) {
                return Err(invalid_needle(&feature_value_type_name(needle)));
            }
            match &*evaluated_haystack {
                Value::String(haystack_string) => match needle {
                    None | Some(FeatureValueRef::Null) => Ok(false),
                    _ if haystack_string.is_empty() => Ok(false),
                    Some(FeatureValueRef::String(s)) => Ok(haystack_string.contains(s)),
                    Some(FeatureValueRef::Bool(b)) => Ok(haystack_string.contains(if b { "true" } else { "false" })),
                    Some(FeatureValueRef::Double(n)) => Ok(haystack_string.contains(&to_string_double(n))),
                    Some(FeatureValueRef::Int(n)) => Ok(haystack_string.contains(&to_string_double(n as f64))),
                    Some(FeatureValueRef::Uint(n)) => Ok(haystack_string.contains(&to_string_double(n as f64))),
                    Some(FeatureValueRef::Array(_) | FeatureValueRef::Object(_)) => Ok(false),
                },
                Value::Array(haystack_array) => Ok(haystack_array.iter().any(|item| feature_value_eq(needle, item))),
                Value::Null => Ok(false),
                other => Err(invalid_haystack(&value_type_name(other))),
            }
        }) {
            return read?;
        }

        let evaluated_needle = self.needle.evaluate_ref(params)?;
        if !matches!(&*evaluated_needle, Value::Bool(_) | Value::String(_) | Value::Number(_) | Value::Null) {
            return Err(invalid_needle(&value_type_name(&evaluated_needle)));
        }

        // A null needle is found only in an array, and nothing is found in an
        // empty string.
        match (&*evaluated_haystack, &*evaluated_needle) {
            (Value::String(_), Value::Null) | (Value::Null, _) => Ok(false),
            (Value::String(haystack_string), Value::String(needle_string)) => {
                Ok(!haystack_string.is_empty() && haystack_string.contains(needle_string.as_str()))
            }
            (Value::String(haystack_string), needle) => {
                Ok(!haystack_string.is_empty() && haystack_string.contains(to_string(needle).as_str()))
            }
            (Value::Array(haystack_array), needle) => Ok(haystack_array.contains(needle)),
            (other, _) => Err(invalid_haystack(&value_type_name(other))),
        }
    }

    pub(crate) fn each_child<'a>(&'a self, visit: &mut dyn FnMut(&'a Expr)) {
        visit(&self.needle);
        visit(&self.haystack);
    }
}
