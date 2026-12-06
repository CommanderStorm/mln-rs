use std::sync::Arc;

use crate::color::Color;
use crate::conversion::{Convertible, Error};
use crate::expression::Functions;
use crate::property::stage::{PropertySet, Stage, Transitionable};
use crate::property::table::{self, InPlace, OwnerSlot, SetPropertyError, StyleProperty};
use crate::types::{LightAnchorType, Position};

/// The light's properties.
#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint, crate = crate)]
pub struct LightProperties<S: Stage = Transitionable> {
    #[property(default = LightAnchorType::Viewport)]
    pub anchor: S::Of<LightAnchorType>,
    #[property(default = Position::new([1.15_f32, 210.0_f32, 30.0_f32]))]
    pub position: S::Of<Position>,
    #[property(default = Color::white())]
    pub color: S::Of<Color>,
    #[property(default = 0.5_f32)]
    pub intensity: S::Of<f32>,
}

/// The style's light.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Light {
    pub properties: LightProperties,
}

impl Light {
    #[must_use]
    pub fn new() -> Self {
        Light::default()
    }

    /// Sets a property (or `<name>-transition`) from a style JSON value,
    /// whose expressions parse against `functions`.
    pub fn set_property(&mut self, name: &str, value: &Convertible<'_>, functions: &Arc<Functions>) -> Option<Error> {
        set_property(&mut InPlace(self), name, value, functions)
    }

    #[must_use]
    pub fn property(&self, name: &str) -> StyleProperty {
        table::property(self, name)
    }
}

fn set_property<O: OwnerSlot<Light>>(
    owner: &mut O,
    name: &str,
    value: &Convertible<'_>,
    functions: &Arc<Functions>,
) -> Option<Error> {
    match table::set_property(owner, name, None, value, functions) {
        Ok(()) => None,
        Err(SetPropertyError::Invalid(error)) => Some(error),
        Err(SetPropertyError::Unknown) => Some(Error::new("light doesn't support this property")),
    }
}

/// Converts the style's `light`, whose expressions parse against `functions`.
pub fn convert_light(value: &Convertible<'_>, functions: &Arc<Functions>, error: &mut Error) -> Option<Light> {
    if !value.is_object() {
        error.message = "light must be an object".to_owned();
        return None;
    }

    let mut light = Light::new();
    for name in table::names::<Light>() {
        let Some(member) = value.object_member(&name) else {
            continue;
        };
        if let Some(conversion_error) = light.set_property(&name, &member, functions) {
            *error = conversion_error;
            return None;
        }
    }

    Some(light)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::property::value::StyleValue as _;
    use crate::tests::util::parse_json;

    fn convert(json: &str) -> Result<Light, String> {
        let mut error = Error::default();
        convert_light(&Convertible::from(&parse_json(json)), &Functions::with_builtins(), &mut error)
            .ok_or(error.message)
    }

    #[test]
    fn a_light_reads_its_properties_and_transitions() {
        let light = convert(
            r#"{"color": {"stops": [[14, "blue"], [16, "red"]]}, "intensity": 0.3, "position": [3, 90, 90],
                "intensity-transition": {"duration": 1000}}"#,
        )
        .unwrap();
        let properties = &light.properties;
        assert!(properties.anchor.value.is_undefined());
        assert_eq!(Some(&0.3), properties.intensity.value.as_constant());
        assert_eq!(Some(std::time::Duration::from_millis(1000)), properties.intensity.options.duration);
        assert_eq!(None, properties.intensity.options.delay);
        assert!(!properties.color.value.as_expression().unwrap().is_zoom_constant());
        assert_eq!(Some(&Position::new([3.0, 90.0, 90.0])), properties.position.value.as_constant());

        let mut light = convert("{}").unwrap();
        let blue = serde_json::json!("blue");
        assert!(light.set_property("color", &Convertible::from(&blue), &Functions::with_builtins()).is_none());
        assert_eq!(Some(&Color::blue()), light.properties.color.value.as_constant());
        let error = light.set_property("colour", &Convertible::from(&blue), &Functions::with_builtins());
        assert_eq!(Some("light doesn't support this property"), error.as_ref().map(|error| error.message.as_str()));
    }

    #[test]
    fn an_invalid_light_is_refused_with_a_reason() {
        for (json, error) in [
            ("[]", "light must be an object"),
            (r#"{"intensity": false}"#, "value must be a number"),
            (r#"{"intensity": {"stops": [[15, "red"], [17, "blue"]]}}"#, "Expected number but found string instead."),
            (r#"{"color": 5}"#, "value must be a string"),
            (r#"{"position": [0, 5]}"#, "value must be an array of 3 numbers"),
            (r#"{"anchor": "something"}"#, "value must be a valid enumeration value"),
        ] {
            assert_eq!(Err(error.to_owned()), convert(json).map(|_| ()), "{json}");
        }
    }
}
