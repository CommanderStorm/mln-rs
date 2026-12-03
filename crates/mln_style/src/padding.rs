// The `Interpolate` impl for `Padding` is in interpolate.rs.

use crate::feature::Value;

/// A set of four numbers representing padding around a box.
#[derive(Clone, Copy, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct Padding {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Padding {
    #[must_use]
    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Padding { top, right, bottom, left }
    }

    /// Same padding on all sides.
    #[must_use]
    pub const fn uniform(value: f32) -> Self {
        Padding::new(value, value, value, value)
    }

    /// Padding values are in CSS order: top, right, bottom, left; 1 to 4 of
    /// them, as in CSS. `None` for any other count.
    #[must_use]
    pub fn from_values(values: &[f32]) -> Option<Self> {
        match *values {
            [all] => Some(Padding::uniform(all)),
            [vertical, horizontal] => Some(Padding::new(vertical, horizontal, vertical, horizontal)),
            [top, horizontal, bottom] => Some(Padding::new(top, horizontal, bottom, horizontal)),
            [top, right, bottom, left] => Some(Padding::new(top, right, bottom, left)),
            _ => None,
        }
    }

    /// Whether any side is nonzero.
    #[must_use]
    pub fn is_nonzero(&self) -> bool {
        self.top != 0.0 || self.right != 0.0 || self.bottom != 0.0 || self.left != 0.0
    }

    /// The edges as `[top, right, bottom, left]`, promoted to `f64`.
    #[must_use]
    pub(crate) fn to_array(self) -> [f64; 4] {
        [f64::from(self.top), f64::from(self.right), f64::from(self.bottom), f64::from(self.left)]
    }

    /// Used by `ValueFactory<Padding>::make()`: floats promote to double.
    #[must_use]
    pub fn serialize(&self) -> Value {
        Value::Array(self.to_array().iter().map(|v| Value::Double(*v)).collect())
    }
}

/// Scales each side.
impl std::ops::Mul<f32> for Padding {
    type Output = Padding;
    fn mul(self, scale: f32) -> Padding {
        Padding::new(self.top * scale, self.right * scale, self.bottom * scale, self.left * scale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversion::{Convertible, Error};
    use crate::expression::{EvaluationContext, Functions};
    use crate::feature::Value as FeatureValue;
    use crate::property::convert::convert_property_value;
    use crate::property::expression::PropertyExpression;
    use crate::tests::util::{StubGeometryTileFeature, property_map};

    #[test]
    fn values_expand_in_css_order() {
        assert_eq!(Padding::from_values(&[1.0]), Some(Padding::uniform(1.0)));
        assert_eq!(Padding::from_values(&[1.0, 2.0]), Some(Padding::new(1.0, 2.0, 1.0, 2.0)));
        assert_eq!(Padding::from_values(&[1.0, 2.0, 3.0]), Some(Padding::new(1.0, 2.0, 3.0, 2.0)));
        assert_eq!(Padding::from_values(&[1.0, 2.0, 3.0, 4.0]), Some(Padding::new(1.0, 2.0, 3.0, 4.0)));
        assert!(Padding::from_values(&[]).is_none());
        assert!(Padding::from_values(&[1.0; 5]).is_none());
    }

    #[test]
    fn scales_each_side_and_is_nonzero_when_any_side_is() {
        assert_eq!(Padding::new(1.0, 2.0, 3.0, 4.0) * 2.0, Padding::new(2.0, 4.0, 6.0, 8.0));
        assert!(!Padding::uniform(0.0).is_nonzero());
        assert!(Padding { left: 1.0, ..Padding::default() }.is_nonzero());
    }

    /// Padding interpolates side by side, after a number or a shorter array
    /// expands to four sides.
    fn expression(json: &str) -> PropertyExpression<Padding> {
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        let mut error = Error::default();
        let converted = convert_property_value::<Padding>(
            &Convertible::from(&value),
            &mut error,
            true,
            false,
            true,
            &Functions::with_builtins(),
        );
        converted.unwrap_or_else(|| panic!("{json}: {}", error.message)).as_expression().unwrap().clone()
    }

    #[test]
    fn interpolates_each_side_after_expanding() {
        let to_padding = r#"["interpolate", ["linear"], ["zoom"], 0, ["to-padding", 0], 1, ["to-padding", ["literal", [8, 16, -32]]]]"#;
        let function = r#"{"type": "exponential", "stops": [[1, 2], [11, [2, 5, 2, 7]]]}"#;
        for (json, zoom, padding) in [
            (to_padding, 0.5, Padding::new(4.0, 8.0, -16.0, 8.0)),
            (function, 0.0, Padding::uniform(2.0)),
            (function, 5.0, Padding::new(2.0, 3.2, 2.0, 4.0)),
            (function, 11.0, Padding::new(2.0, 5.0, 2.0, 7.0)),
        ] {
            assert_eq!(
                expression(json).evaluate(&EvaluationContext::new(zoom), Padding::default()),
                padding,
                "{json} at {zoom}"
            );
        }
    }

    /// An identity function expands the feature's value as CSS does, and a
    /// feature without the property, or with one that isn't a padding, takes
    /// the function's default.
    #[test]
    fn identity_function_expands_the_feature_value_or_takes_its_default() {
        let expression = expression(r#"{"type": "identity", "property": "foo", "default": [3, 7, 9, 11]}"#);
        let numbers = |values: &[f64]| FeatureValue::Array(values.iter().map(|&v| FeatureValue::Double(v)).collect());
        for (properties, padding) in [
            (vec![("foo", numbers(&[2.0, 4.0, 6.0]))], Padding::new(2.0, 4.0, 6.0, 4.0)),
            (vec![("foo", FeatureValue::Double(3.0))], Padding::uniform(3.0)),
            (vec![("foo", FeatureValue::String("wide".to_owned()))], Padding::new(3.0, 7.0, 9.0, 11.0)),
            (vec![], Padding::new(3.0, 7.0, 9.0, 11.0)),
        ] {
            let feature = StubGeometryTileFeature::new(property_map(&properties));
            assert_eq!(
                expression.evaluate(&EvaluationContext::with_zoom_feature(0.0, Some(&feature)), Padding::default()),
                padding,
                "{properties:?}"
            );
        }
    }

    /// A number pads every side; an array of one to four numbers pads the
    /// sides in CSS's order.
    #[test]
    fn style_json_converts_in_css_order() {
        use crate::conversion::{Converter, Convertible, Error};

        let convert = |json: &str| {
            let mut error = Error::default();
            let value: serde_json::Value = serde_json::from_str(json).unwrap();
            <Padding as Converter>::convert(&Convertible::from(&value), &mut error).ok_or(error.message)
        };
        for (json, expected) in [
            ("3", Padding::new(3.0, 3.0, 3.0, 3.0)),
            ("[3.5, 4.5]", Padding::new(3.5, 4.5, 3.5, 4.5)),
            ("[2, 3, 1]", Padding::new(2.0, 3.0, 1.0, 3.0)),
            ("[-2.5, -3.5, -1.0, -0.5]", Padding::new(-2.5, -3.5, -1.0, -0.5)),
        ] {
            assert_eq!(Ok(expected), convert(json), "{json}");
        }
        let error = "value must be a number or an array of numbers (between 1 and 4 elements)";
        for json in ["null", "false", "[]", "[1, 2, 3, 4, 5]", "[true, false]", "[null]", r#"{"foo": 1}"#] {
            assert_eq!(Err(error.to_owned()), convert(json), "{json}");
        }
    }
}
