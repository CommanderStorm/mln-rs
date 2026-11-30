// The Rust expression for a property's default: the spec's `default`
// converted to the property's evaluated type. A property without a default
// gets its type's default value. Defaults that don't fit the type are
// generator errors.

use serde_json::Value;

use crate::spec::Property;
use crate::types::{EvaluatedType, camelize, evaluated_type};

/// The default of `property`, as a Rust expression of its evaluated type.
#[must_use]
pub(crate) fn default_expr(property: &Property) -> String {
    let t = evaluated_type(property);
    let Some(value) = property.default() else { return value_initialized(&t) };
    let expr = match &t {
        EvaluatedType::NumberArray => {
            value_expr(value, &EvaluatedType::Float).map(|e| format!("NumberArray::new(vec![{e}])"))
        }
        EvaluatedType::ColorArray => {
            value_expr(value, &EvaluatedType::Color).map(|e| format!("ColorArray::new(vec![{e}])"))
        }
        _ => value_expr(value, &t),
    };
    expr.unwrap_or_else(|| panic!("{}: default {value} is not a {}", property.name, t.rust()))
}

/// The Rust expression for `value` as a `t`, or `None` when it isn't one.
fn value_expr(value: &Value, t: &EvaluatedType) -> Option<String> {
    Some(match t {
        EvaluatedType::Bool => value.as_bool()?.to_string(),
        EvaluatedType::Float => f32_literal(as_f32(value)?),
        EvaluatedType::Double => f64_literal(value.as_f64()?),
        EvaluatedType::Rotation => format!("Rotation::new({})", f64_literal(value.as_f64()?)),
        EvaluatedType::Enum(name) => format!("{name}::{}", camelize(value.as_str()?)),
        EvaluatedType::Color => color_expr(value.as_str()?),
        EvaluatedType::String
        | EvaluatedType::Formatted
        | EvaluatedType::Image
        | EvaluatedType::VariableAnchorOffsetCollection => match (t, value.as_str()?) {
            (_, "") => value_initialized(t),
            (EvaluatedType::String, s) => format!("{}.to_owned()", string_literal(s)),
            (EvaluatedType::Formatted, s) => format!("Formatted::from_plain({})", string_literal(s)),
            (EvaluatedType::Image, s) => format!("Image::new({})", string_literal(s)),
            _ => return None,
        },
        EvaluatedType::Padding => {
            let values = match value {
                Value::Array(items) => items.iter().map(as_f32).collect::<Option<Vec<_>>>()?,
                v => vec![as_f32(v)?],
            };
            match values.as_slice() {
                [all] => format!("Padding::uniform({})", f32_literal(*all)),
                [top, right, bottom, left] => format!(
                    "Padding::new({}, {}, {}, {})",
                    f32_literal(*top),
                    f32_literal(*right),
                    f32_literal(*bottom),
                    f32_literal(*left)
                ),
                _ => return None,
            }
        }
        EvaluatedType::Position | EvaluatedType::NumberArray | EvaluatedType::ColorArray => return None,
        EvaluatedType::Array(element, n) => {
            let items = value.as_array().filter(|items| items.len() == *n)?;
            format!("[{}]", items.iter().map(|item| value_expr(item, element)).collect::<Option<Vec<_>>>()?.join(", "))
        }
        EvaluatedType::Vector(element) => {
            let items = value.as_array()?;
            if items.is_empty() {
                "Vec::new()".into()
            } else {
                let items = items.iter().map(|item| value_expr(item, element)).collect::<Option<Vec<_>>>()?;
                format!("vec![{}]", items.join(", "))
            }
        }
    })
}

/// A CSS color: the named constants for opaque black and white, the default
/// for transparent black, else the premultiplied components.
fn color_expr(s: &str) -> String {
    let [r, g, b, a] =
        mln_style::color::Color::parse_straight(s).unwrap_or_else(|| panic!("Could not parse CSS color {s:?}"));
    match [r * a, g * a, b * a, a] {
        [0.0, 0.0, 0.0, 0.0] => "Color::default()".into(),
        [0.0, 0.0, 0.0, 1.0] => "Color::black()".into(),
        [1.0, 1.0, 1.0, 1.0] => "Color::white()".into(),
        c => format!(
            "Color::new({}, {}, {}, {})",
            f32_literal(c[0] as f32),
            f32_literal(c[1] as f32),
            f32_literal(c[2] as f32),
            f32_literal(c[3] as f32)
        ),
    }
}

/// The f32 nearest the decimal the spec writes (not the f64 nearest it,
/// rounded again).
fn as_f32(value: &Value) -> Option<f32> {
    let Value::Number(n) = value else { return None };
    n.to_string().parse().ok()
}

/// The value of a type without a default in the spec.
fn value_initialized(t: &EvaluatedType) -> String {
    match t {
        EvaluatedType::Bool => "false".into(),
        EvaluatedType::Float => "0.0_f32".into(),
        EvaluatedType::Double => "0.0_f64".into(),
        EvaluatedType::String => "String::new()".into(),
        EvaluatedType::Vector(_) => "Vec::new()".into(),
        EvaluatedType::Array(element, n) => format!("[{}]", vec![value_initialized(element); *n].join(", ")),
        EvaluatedType::Enum(name) => format!("{name}::Undefined"),
        other => format!("{}::default()", other.rust()),
    }
}

/// A Rust f32 literal that denotes exactly `value`.
fn f32_literal(value: f32) -> String {
    assert!(value.is_finite(), "non-finite default {value}");
    format!("{value:?}_f32")
}

fn f64_literal(value: f64) -> String {
    assert!(value.is_finite(), "non-finite default {value}");
    format!("{value:?}_f64")
}

fn string_literal(s: &str) -> String {
    assert!(
        s.chars().all(|c| (' '..='~').contains(&c) && c != '"' && c != '\\'),
        "string default {s:?} needs escaping"
    );
    format!("\"{s}\"")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn floats_are_the_nearest_f32_to_the_decimal() {
        assert_eq!(value_expr(&json!(0.85), &EvaluatedType::Float).unwrap(), "0.85_f32");
        assert_eq!(value_expr(&json!(1), &EvaluatedType::Float).unwrap(), "1.0_f32");
    }

    #[test]
    fn transparent_colors_are_the_default() {
        assert_eq!(value_expr(&json!("rgba(0, 0, 0, 0)"), &EvaluatedType::Color).unwrap(), "Color::default()");
        assert_eq!(value_expr(&json!("#000"), &EvaluatedType::Color).unwrap(), "Color::black()");
    }

    #[test]
    fn padding_takes_one_or_four_values() {
        assert_eq!(value_expr(&json!([2]), &EvaluatedType::Padding).unwrap(), "Padding::uniform(2.0_f32)");
        assert_eq!(
            value_expr(&json!([1, 2, 3, 4]), &EvaluatedType::Padding).unwrap(),
            "Padding::new(1.0_f32, 2.0_f32, 3.0_f32, 4.0_f32)"
        );
    }
}
