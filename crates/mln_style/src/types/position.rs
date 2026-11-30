use crate::interpolate::Interpolate;
use crate::math::deg2radf;

/// A spherical position (radial, azimuthal, polar) with its cached cartesian
/// form.
#[derive(Clone, Copy, Debug, Default, mln_wire::Wire)]
pub struct Position {
    radial: f32,
    azimuthal: f32,
    polar: f32,
    x: f32,
    y: f32,
    z: f32,
}

impl Position {
    #[must_use]
    pub fn new(position: [f32; 3]) -> Self {
        let mut p = Position { radial: position[0], azimuthal: position[1], polar: position[2], ..Default::default() };
        p.calculate_cartesian();
        p
    }

    #[must_use]
    pub fn cartesian(&self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    #[must_use]
    pub fn spherical(&self) -> [f32; 3] {
        [self.radial, self.azimuthal, self.polar]
    }

    /// Utility function to be used only during interpolation; this leaves
    /// spherical coordinates undefined.
    pub(crate) fn set_cartesian(&mut self, position: [f32; 3]) {
        self.x = position[0];
        self.y = position[1];
        self.z = position[2];
    }

    fn calculate_cartesian(&mut self) {
        // We abstract "north"/"up" (compass-wise) to be 0° when really this is
        // 90° (π/2): we correct for that here
        let a = deg2radf(self.azimuthal + 90.0);
        let p = deg2radf(self.polar);

        self.x = self.radial * a.cos() * p.sin();
        self.y = self.radial * a.sin() * p.sin();
        self.z = self.radial * p.cos();
    }
}

impl PartialEq for Position {
    fn eq(&self, other: &Self) -> bool {
        self.radial == other.radial && self.azimuthal == other.azimuthal && self.polar == other.polar
        // TODO this doesn't address wrapping, which would be better addressed
        // by comparing cartesian coordinates but being calculated floats are ont to be trusted.
    }
}

/// Interpolates the cartesian coordinates.
impl Interpolate for Position {
    fn interpolate(&self, to: &Self, t: f64) -> Self {
        let mut pos = Position::default();
        pos.set_cartesian(self.cartesian().interpolate(&to.cartesian(), t));
        pos
    }
}

#[cfg(test)]
mod tests {
    use approx::assert_abs_diff_eq;

    use super::*;

    /// The cartesian form of radial, azimuthal and polar coordinates, with
    /// the azimuth measured from north and angles a turn apart alike.
    #[test]
    fn cartesian_from_spherical() {
        for (spherical, cartesian) in [
            ([2.0, 10.0, 270.0], [0.347_296_4, -1.969_615_5, 0.0]),
            ([1.0, 80.0, 270.0], [0.984_807_7, -0.173_648_2, 0.0]),
            ([1.15, 210.0, 30.0], [0.287_5, -0.497_964_6, 0.995_929_2]),
            ([2.0, 30.0, 10.0], [-0.173_648_2, 0.300_767_3, 1.969_615_5]),
            ([2.0, 30.0, 370.0], [-0.173_648_2, 0.300_767_3, 1.969_615_5]),
        ] {
            let position = Position::new(spherical);
            assert_eq!(position.spherical(), spherical);
            assert_abs_diff_eq!(&position.cartesian()[..], &cartesian[..], epsilon = 1e-5);
        }
    }
}
