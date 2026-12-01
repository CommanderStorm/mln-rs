#[derive(Clone, Debug)]
pub struct ProgramParameters {
    // The order is that of the defines in the shaders' keys.
    defines: Vec<(String, String)>,
}

/// The define value: the shortest digits, with a trailing ".0" for a whole
/// number. Only the shaders' keys hold it.
fn to_string_decimal(value: f32) -> String {
    let v = f64::from(value);
    if v.is_finite() && v == v.trunc() { format!("{v:.1}") } else { format!("{v}") }
}

impl ProgramParameters {
    #[must_use]
    pub fn new(pixel_ratio: f32) -> Self {
        let defines = vec![("DEVICE_PIXEL_RATIO".to_owned(), to_string_decimal(pixel_ratio))];
        ProgramParameters { defines }
    }

    /// Each define's name and value (empty for a bare name), in the shaders'
    /// keys' order.
    #[must_use]
    pub fn defines(&self) -> &[(String, String)] {
        &self.defines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixel ratio is a float literal in the shaders, a whole one too.
    #[test]
    fn the_pixel_ratio_defines_a_float_literal() {
        for (pixel_ratio, value) in [(1.0, "1.0"), (2.5, "2.5"), (3.0, "3.0")] {
            let defines = ProgramParameters::new(pixel_ratio).defines().to_vec();
            assert_eq!(defines, [("DEVICE_PIXEL_RATIO".to_owned(), value.to_owned())], "{pixel_ratio}");
        }
    }
}
