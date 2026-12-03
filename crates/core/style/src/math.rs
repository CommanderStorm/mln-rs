//! Math helpers: angle conversion, clamping, wrapping, and floating-point
//! minimum and maximum.
//!
//! The floating-point minimum and maximum are `fmin`/`fmax` and
//! `fminf`/`fmaxf`: a NaN argument loses to a number, and when the two
//! compare equal (`-0.0` and `+0.0`) they return the first. Don't use
//! `f64::min`/`f64::max` or `f32::min`/`f32::max` where signed zeros matter:
//! Rust leaves that choice unspecified.

use std::f64::consts::PI;

// --- Angles ---

/// Converts degrees to radians.
#[must_use]
pub const fn deg2rad(deg: f64) -> f64 {
    deg * PI / 180.0
}

/// Converts degrees to radians (f32).
#[must_use]
pub const fn deg2radf(deg: f32) -> f32 {
    deg * std::f32::consts::PI / 180.0
}

/// Converts radians to degrees.
#[must_use]
pub const fn rad2deg(rad: f64) -> f64 {
    rad * 180.0 / PI
}

// --- Min and max ---

/// The maximum: NaN loses; equal operands (±0) return `a`.
#[must_use]
pub fn fmax(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        b
    } else if b.is_nan() || a >= b {
        a
    } else {
        b
    }
}

/// The minimum: NaN loses; equal operands (±0) return `a`.
#[must_use]
pub fn fmin(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        b
    } else if b.is_nan() || a <= b {
        a
    } else {
        b
    }
}

/// The maximum of two f32s: NaN loses; equal operands (±0) return `a`.
#[must_use]
pub fn fmaxf(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        b
    } else if b.is_nan() || a >= b {
        a
    } else {
        b
    }
}

/// The minimum of two f32s: NaN loses; equal operands (±0) return `a`.
#[must_use]
pub fn fminf(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        b
    } else if b.is_nan() || a <= b {
        a
    } else {
        b
    }
}

// --- Clamp ---
// `fmax(min, fmin(max, value))`: a NaN value clamps to `max` rather than
// propagating.

/// Clamp for f64.
#[must_use]
pub fn clamp_f64(value: f64, min_: f64, max_: f64) -> f64 {
    fmax(min_, fmin(max_, value))
}

/// Clamp for f32.
#[must_use]
pub fn clamp_f32(value: f32, min_: f32, max_: f32) -> f32 {
    fmaxf(min_, fminf(max_, value))
}

// --- Wrap ---

/// Constrains n to the given range (including min, excluding max) via modular
/// arithmetic.
#[must_use]
pub fn wrap(value: f64, min: f64, max: f64) -> f64 {
    if value >= min && value < max {
        return value;
    } else if value == max {
        return min;
    }

    let delta = max - min;
    let wrapped = min + (value - min) % delta; // `%` on floats is C fmod
    if value < min { wrapped + delta } else { wrapped }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_keeps_min_and_turns_max_into_min() {
        for (value, min, max, wrapped) in [
            (4.0, 0.0, 12.0, 4.0),
            (0.0, 0.0, 12.0, 0.0),
            (12.0, 0.0, 12.0, 0.0),
            (16.0, 0.0, 12.0, 4.0),
            (-3.0, 0.0, 12.0, 9.0),
            (180.0, -180.0, 180.0, -180.0),
            (-180.0, -180.0, 180.0, -180.0),
            (190.0, -180.0, 180.0, -170.0),
            (-190.0, -180.0, 180.0, 170.0),
        ] {
            assert_eq!(wrap(value, min, max), wrapped, "wrap({value}, {min}, {max})");
        }
    }

    #[test]
    fn clamp_min_and_max_skip_nan() {
        assert_eq!(clamp_f64(f64::NAN, 0.0, 1.0), 1.0);
        assert_eq!(clamp_f64(0.0, f64::NAN, f64::NAN), 0.0);
        assert_eq!(clamp_f64(0.0, f64::MIN, f64::MAX), 0.0);
        assert_eq!(clamp_f64(2.0, 0.0, 1.0), 1.0);
        assert_eq!(clamp_f64(-2.0, 0.0, 1.0), 0.0);
        assert_eq!(clamp_f64(-0.0, 0.0, 1.0).to_bits(), 0.0f64.to_bits());
        assert_eq!(fmin(-0.0, 0.0).to_bits(), (-0.0f64).to_bits());
        assert_eq!(fmax(0.0, -0.0).to_bits(), 0.0f64.to_bits());
        assert_eq!(fmin(f64::NAN, -1.0), -1.0);
        assert_eq!(fmax(f64::NAN, 1.0), 1.0);
    }
}
