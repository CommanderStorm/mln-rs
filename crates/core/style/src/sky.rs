use std::sync::Arc;

use crate::color::Color;
use crate::conversion::{Convertible, Error};
use crate::expression::Functions;
use crate::property::stage::{PropertySet, Stage, Transitionable};
use crate::property::table::{self, InPlace, SetPropertyError, StyleProperty};

/// The sky's properties.
#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint, crate = crate)]
pub struct SkyProperties<S: Stage = Transitionable> {
    #[property(default = 0.8_f32)]
    pub atmosphere_blend: S::Of<f32>,
    #[property(default = Color::white())]
    pub fog_color: S::Of<Color>,
    #[property(default = 0.5_f32)]
    pub fog_ground_blend: S::Of<f32>,
    #[property(default = Color::white())]
    pub horizon_color: S::Of<Color>,
    #[property(default = 0.8_f32)]
    pub horizon_fog_blend: S::Of<f32>,
    #[property(
        default = Color::rgba(136.0_f32 / 255.0_f32, 198.0_f32 / 255.0_f32, 252.0_f32 / 255.0_f32, 1.0_f32)
    )]
    pub sky_color: S::Of<Color>,
    #[property(default = 0.8_f32)]
    pub sky_horizon_blend: S::Of<f32>,
}

/// The style's sky.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sky {
    pub properties: SkyProperties,
}

impl Sky {
    #[must_use]
    pub fn new() -> Self {
        Sky::default()
    }

    /// Sets a property (or `<name>-transition`) from a style JSON value,
    /// whose expressions parse against `functions`.
    pub fn set_property(&mut self, name: &str, value: &Convertible<'_>, functions: &Arc<Functions>) -> Option<Error> {
        match table::set_property(&mut InPlace(self), name, None, value, functions) {
            Ok(()) => None,
            Err(SetPropertyError::Invalid(error)) => Some(error),
            Err(SetPropertyError::Unknown) => Some(Error::new("sky doesn't support this property")),
        }
    }

    #[must_use]
    pub fn property(&self, name: &str) -> StyleProperty {
        table::property(self, name)
    }
}

/// Converts the style's `sky`, whose expressions parse against `functions`.
pub fn convert_sky(value: &Convertible<'_>, functions: &Arc<Functions>, error: &mut Error) -> Option<Sky> {
    if !value.is_object() {
        error.message = "sky must be an object".to_owned();
        return None;
    }

    let mut sky = Sky::new();
    for name in table::names::<Sky>() {
        let Some(member) = value.object_member(&name) else {
            continue;
        };
        if let Some(conversion_error) = sky.set_property(&name, &member, functions) {
            *error = conversion_error;
            return None;
        }
    }

    Some(sky)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sky_that_doesnt_convert_says_why() {
        // (sky, error)
        let cases = [
            ("[]", "sky must be an object"),
            (r#"{"atmosphere-blend": "opaque"}"#, "value must be a number"),
            (r#"{"sky-color": 5}"#, "value must be a string"),
        ];
        for (json, message) in cases {
            let json: serde_json::Value = serde_json::from_str(json).expect("JSON");
            let mut error = Error::default();
            assert_eq!(None, convert_sky(&Convertible::from(&json), &Functions::with_builtins(), &mut error), "{json}");
            assert_eq!(message, error.message, "{json}");
        }
    }

    #[test]
    fn a_sky_property_reads_its_transition() {
        let json = serde_json::json!({
            "sky-color": "#123456",
            "sky-color-transition": {"duration": 1000, "delay": 20},
        });
        let mut error = Error::default();
        let sky = convert_sky(&Convertible::from(&json), &Functions::with_builtins(), &mut error).expect("sky");
        let options = &sky.properties.sky_color.options;
        assert_eq!(Some(std::time::Duration::from_millis(1000)), options.duration);
        assert_eq!(Some(std::time::Duration::from_millis(20)), options.delay);
    }
}
