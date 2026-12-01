use crate::interpolate::Interpolate;

/// An angle in degrees, wrapped into 0..360.
#[derive(Clone, Copy, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct Rotation {
    angle: f64,
}

impl Rotation {
    #[must_use]
    pub fn new(angle: f64) -> Self {
        Rotation { angle: crate::math::wrap(angle, 0.0, Self::PERIOD) }
    }

    const PERIOD: f64 = 360.0;

    #[must_use]
    pub fn angle(&self) -> f64 {
        self.angle
    }
}

impl From<f64> for Rotation {
    fn from(angle: f64) -> Self {
        Rotation::new(angle)
    }
}

/// Interpolates along the shorter way around the period.
impl Interpolate for Rotation {
    fn interpolate(&self, to: &Self, t: f64) -> Self {
        let a = self;
        let b = to;
        let period = Rotation::PERIOD;
        let a_angle = a.angle() % period;
        let b_angle = b.angle() % period;

        if a_angle - b_angle > period * 0.5 {
            return Rotation::new((a_angle * (1.0 - t) + (b_angle + period) * t) % period);
        }

        if a_angle - b_angle < period * -0.5 {
            return Rotation::new(((a_angle + period) * (1.0 - t) + b_angle * t) % period);
        }

        Rotation::new(a_angle * (1.0 - t) + b_angle * t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_wrap_into_0_to_360() {
        assert_eq!(Rotation::new(370.0).angle(), 10.0);
        assert_eq!(Rotation::new(-10.0).angle(), 350.0);
        assert_eq!(Rotation::new(360.0).angle(), 0.0);
    }

    #[test]
    fn interpolates_the_short_way() {
        for (from, to) in [(350.0, 10.0), (10.0, 350.0), (42.0, -42.0)] {
            let r = Rotation::new(from).interpolate(&Rotation::new(to), 0.5);
            assert_eq!(r.angle(), 0.0, "{from} to {to}");
        }
    }
}
