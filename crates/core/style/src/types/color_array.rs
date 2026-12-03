use std::ops::Deref;

use crate::color::{Color, ColorSpace};
use crate::feature::Value;
use crate::interpolate::Interpolate;

/// A `colorArray` property value: one or more colors that interpolate
/// element by element.
#[derive(Clone, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct ColorArray {
    values: Vec<Color>,
}

impl ColorArray {
    #[must_use]
    pub fn new(values: Vec<Color>) -> Self {
        ColorArray { values }
    }

    #[must_use]
    pub fn serialize(&self) -> Value {
        Value::Array(self.values.iter().map(|c| Value::String(c.serialize_string())).collect())
    }

    /// Interpolates element by element in `color_space`. Fails when the
    /// lengths differ.
    pub fn interpolate_in_space(a: &Self, b: &Self, t: f64, color_space: ColorSpace) -> Result<Self, String> {
        if a.values.len() != b.values.len() {
            return Err(format!(
                "Cannot interpolate values of different length. from: {}, to: {}",
                a.values.len(),
                b.values.len()
            ));
        }
        Ok(ColorArray {
            values: a.values.iter().zip(&b.values).map(|(x, y)| Color::interpolate(x, y, t, color_space)).collect(),
        })
    }
}

impl Deref for ColorArray {
    type Target = [Color];

    fn deref(&self) -> &[Color] {
        &self.values
    }
}

/// Interpolates element by element in RGB when the lengths match; otherwise
/// keeps `self`.
impl Interpolate for ColorArray {
    fn interpolate(&self, to: &Self, t: f64) -> Self {
        Self::interpolate_in_space(self, to, t, ColorSpace::Rgb).unwrap_or_else(|_| self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_element_wise_and_rejects_mismatched_lengths() {
        let a = ColorArray::new(vec![Color::black(), Color::white()]);
        let b = ColorArray::new(vec![Color::white(), Color::black()]);
        let short = ColorArray::new(vec![Color::white()]);
        let gray = Color::rgba(0.5, 0.5, 0.5, 1.0);

        assert_eq!(
            ColorArray::interpolate_in_space(&a, &b, 0.5, ColorSpace::Rgb).unwrap(),
            ColorArray::new(vec![gray, gray])
        );
        assert!(ColorArray::interpolate_in_space(&a, &short, 0.5, ColorSpace::Rgb).is_err());
        assert_eq!(a.interpolate(&b, 0.5), ColorArray::new(vec![gray, gray]));
        assert_eq!(a.interpolate(&short, 0.5), a);
    }

    #[test]
    fn serialize_round_trip_preserves_fractional_colors() {
        use crate::conversion::{Convertible, Error, convert};

        let original = ColorArray::new(vec![
            Color::rgba(0.5, 0.5, 0.5, 1.0),
            Color::parse("rgba(1, 2, 3, 0.678)").unwrap(),
            Color::parse("rgba(9, 0, 0, 0.2)").unwrap(),
            Color::parse("rgba(255, 0, 0, 0)").unwrap(),
            Color::parse("color(display-p3 0 1 0)").unwrap(),
            Color::parse("color(display-p3 0 1 0 / 0.5)").unwrap(),
            Color::parse("color(display-p3 0 1 0 / 0)").unwrap(),
            Color::parse("color(display-p3 -0.1 -0.1 -0.1)").unwrap(),
            Color::parse("oklch(0.7 0.3 140)").unwrap(),
        ]);
        let serialized = original.serialize();
        let mut error = Error::default();
        let reparsed = convert::<ColorArray>(&Convertible::from(&serialized), &mut error)
            .unwrap_or_else(|| panic!("{}", error.message));
        assert_eq!(reparsed, original);
        assert_eq!(reparsed.serialize(), serialized);
    }
}
