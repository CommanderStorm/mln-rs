use serde_json::Value;

use crate::spec::Property;

/// The camel-case spelling of a property name (`line-gap-width` ->
/// `LineGapWidth`).
#[must_use]
pub(crate) fn camelize(s: &str) -> String {
    let mut result = String::new();
    let mut upper_next = true;
    for c in s.chars() {
        if upper_next {
            result.extend(c.to_uppercase());
            upper_next = false;
        } else if c == '-' {
            upper_next = true;
        } else {
            result.push(c);
        }
    }
    result
}

/// The Rust spelling of a property name (`line-gap-width` -> `line_gap_width`).
#[must_use]
pub(crate) fn snake(s: &str) -> String {
    s.replace('-', "_")
}

/// The evaluated type of a property.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EvaluatedType {
    Bool,
    Float,
    Double,
    String,
    Color,
    NumberArray,
    ColorArray,
    Padding,
    Image,
    Formatted,
    VariableAnchorOffsetCollection,
    Position,
    Rotation,
    /// An enum of `crate::types`, e.g. `LineCapType`.
    Enum(String),
    Array(Box<EvaluatedType>, usize),
    Vector(Box<EvaluatedType>),
}

impl EvaluatedType {
    #[must_use]
    pub(crate) fn rust(&self) -> String {
        match self {
            EvaluatedType::Bool => "bool".into(),
            EvaluatedType::Float => "f32".into(),
            EvaluatedType::Double => "f64".into(),
            EvaluatedType::String => "String".into(),
            EvaluatedType::Color => "Color".into(),
            EvaluatedType::NumberArray => "NumberArray".into(),
            EvaluatedType::ColorArray => "ColorArray".into(),
            EvaluatedType::Padding => "Padding".into(),
            EvaluatedType::Image => "Image".into(),
            EvaluatedType::Formatted => "Formatted".into(),
            EvaluatedType::VariableAnchorOffsetCollection => "VariableAnchorOffsetCollection".into(),
            EvaluatedType::Position => "Position".into(),
            EvaluatedType::Rotation => "Rotation".into(),
            EvaluatedType::Enum(name) => name.clone(),
            EvaluatedType::Array(t, n) => format!("[{}; {n}]", t.rust()),
            EvaluatedType::Vector(t) => format!("Vec<{}>", t.rust()),
        }
    }

    /// The named (non-primitive) Rust types this type mentions, for `use`
    /// lines.
    pub(crate) fn named_types(&self, out: &mut Vec<String>) {
        match self {
            EvaluatedType::Bool | EvaluatedType::Float | EvaluatedType::Double | EvaluatedType::String => {}
            EvaluatedType::Array(t, _) | EvaluatedType::Vector(t) => t.named_types(out),
            other => out.push(other.rust()),
        }
    }
}

/// What a property's type depends on. An array's element type is the type
/// `value` with the array's name and no other fields.
struct TypeQuery<'a> {
    name: &'a str,
    kind: &'a str,
    value: Option<&'a str>,
    length: Option<usize>,
    period: Option<&'a Value>,
    units: Option<&'a str>,
    light: bool,
}

fn evaluated_type_of(q: &TypeQuery<'_>) -> EvaluatedType {
    let name = q.name;
    if name.contains("text-variable-anchor-offset") {
        return EvaluatedType::VariableAnchorOffsetCollection;
    }
    if name.ends_with("-translate-anchor") {
        return EvaluatedType::Enum("TranslateAnchorType".into());
    }
    // `text-rotation-alignment` has its own enum, for `viewport-glyph`.
    if name != "text-rotation-alignment"
        && ["-rotation-alignment", "-pitch-alignment", "-illumination-alignment"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
    {
        return EvaluatedType::Enum("AlignmentType".into());
    }
    if name.ends_with("-layer-blend") {
        return EvaluatedType::Enum("LayerBlendType".into());
    }
    if name == "text-anchor" || name == "icon-anchor" {
        return EvaluatedType::Enum("SymbolAnchorType".into());
    }
    if name.contains("position") {
        return EvaluatedType::Position;
    }
    match q.kind {
        "boolean" => EvaluatedType::Bool,
        "number" => {
            // TODO: Check if 'Rotation' should be used for other properties,
            // such as icon-rotate
            let period_is_360 = q.period.and_then(Value::as_f64) == Some(360.0);
            if name.ends_with("bearing") && period_is_360 && q.units == Some("degrees") {
                return EvaluatedType::Rotation;
            }
            if name.ends_with("location") { EvaluatedType::Double } else { EvaluatedType::Float }
        }
        "numberArray" => EvaluatedType::NumberArray,
        "colorArray" => EvaluatedType::ColorArray,
        "resolvedImage" => EvaluatedType::Image,
        "formatted" => EvaluatedType::Formatted,
        "string" => EvaluatedType::String,
        "enum" => EvaluatedType::Enum(format!("{}{}Type", if q.light { "Light" } else { "" }, camelize(name))),
        "color" => EvaluatedType::Color,
        "padding" => EvaluatedType::Padding,
        "array" => {
            let element = evaluated_type_of(&TypeQuery {
                name: q.name,
                kind: q.value.unwrap_or_else(|| panic!("{name}: array without a value type")),
                value: None,
                length: None,
                period: None,
                units: None,
                light: q.light,
            });
            match q.length {
                Some(n) => EvaluatedType::Array(Box::new(element), n),
                None => EvaluatedType::Vector(Box::new(element)),
            }
        }
        other => panic!("unknown type {other} for {name}"),
    }
}

#[must_use]
pub(crate) fn evaluated_type(property: &Property) -> EvaluatedType {
    evaluated_type_of(&TypeQuery {
        name: &property.name,
        kind: property.kind(),
        value: property.value(),
        length: property.length(),
        period: property.period(),
        units: property.units(),
        light: property.light,
    })
}

/// Whether the property can depend on the feature.
#[must_use]
pub(crate) fn is_data_driven(property: &Property) -> bool {
    matches!(property.property_type(), Some("data-driven" | "cross-faded-data-driven"))
}

#[must_use]
pub(crate) fn is_color_ramp(property: &Property) -> bool {
    property.property_type() == Some("color-ramp")
}

/// The `use` paths of the value types the properties mention.
pub(crate) fn imports_for<'a>(properties: impl Iterator<Item = &'a Property>) -> Vec<String> {
    let mut names = Vec::new();
    for p in properties {
        if is_color_ramp(p) {
            names.push("Color".into());
            continue;
        }
        let t = evaluated_type(p);
        if matches!(t, EvaluatedType::ColorArray) && p.default().is_some() {
            names.push("Color".into());
        }
        t.named_types(&mut names);
    }
    names.iter().map(|name| type_path(name)).collect()
}

fn type_path(name: &str) -> String {
    match name {
        "Color" => "crate::color::Color".into(),
        "Padding" => "crate::padding::Padding".into(),
        "Image" | "Formatted" => format!("crate::expression::{name}"),
        _ => format!("crate::types::{name}"),
    }
}
