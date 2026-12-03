use std::ops::Deref;

use crate::feature::Value;
use crate::interpolate::Interpolate;

/// A `numberArray` property value: one or more numbers that interpolate
/// element by element.
#[derive(Clone, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct NumberArray {
    values: Vec<f32>,
}

impl NumberArray {
    #[must_use]
    pub fn new(values: Vec<f32>) -> Self {
        NumberArray { values }
    }

    #[must_use]
    pub fn serialize(&self) -> Value {
        Value::Array(self.values.iter().map(|&v| Value::Double(f64::from(v))).collect())
    }

    /// Interpolates element by element. Fails when the lengths differ.
    pub fn interpolate_checked(a: &Self, b: &Self, t: f64) -> Result<Self, String> {
        if a.values.len() != b.values.len() {
            return Err(format!(
                "Cannot interpolate values of different length. from: {}, to: {}",
                a.values.len(),
                b.values.len()
            ));
        }
        Ok(NumberArray { values: a.values.iter().zip(&b.values).map(|(x, y)| x.interpolate(y, t)).collect() })
    }
}

impl Deref for NumberArray {
    type Target = [f32];

    fn deref(&self) -> &[f32] {
        &self.values
    }
}

/// Interpolates element by element when the lengths match; otherwise keeps
/// `self`.
impl Interpolate for NumberArray {
    fn interpolate(&self, to: &Self, t: f64) -> Self {
        Self::interpolate_checked(self, to, t).unwrap_or_else(|_| self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_element_wise_and_rejects_mismatched_lengths() {
        let a = NumberArray::new(vec![0.0, 10.0]);
        let b = NumberArray::new(vec![20.0, 30.0]);
        let short = NumberArray::new(vec![5.0]);

        assert_eq!(NumberArray::interpolate_checked(&a, &b, 0.25).unwrap(), NumberArray::new(vec![5.0, 15.0]));
        assert!(NumberArray::interpolate_checked(&a, &short, 0.5).is_err());
        assert_eq!(a.interpolate(&b, 0.5), NumberArray::new(vec![10.0, 20.0]));
        assert_eq!(a.interpolate(&short, 0.5), a);
    }
}
