//! The stages a property set goes through, from the values the style sets
//! to the value for a single feature.
//!
//! A set is a single struct with a type parameter for the stage, and it
//! derives [`PropertySet`].
//!
//! ```ignore
//! #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
//! #[property_set(paint)]
//! pub struct DotPaintProperties<S: Stage = Transitionable> {
//!     #[property(data_driven, default = 5.0_f32)]
//!     pub dot_radius: S::Of<f32>,
//! }
//! ```
//!
//! A paint set goes from [`Transitionable`] through [`Transitioning`] to
//! [`PossiblyEvaluated`]. A layout set goes from [`Unevaluated`] to
//! [`PossiblyEvaluated`] and then [`Evaluated`].

/// Derives a property set's stages. The `mln_style_derive` crate documents
/// its attributes.
pub use mln_style_derive::PropertySet;

use crate::color::Color;
use crate::property::color_ramp::ColorRampPropertyValue;
use crate::property::value::PropertyValue;
use crate::property::{evaluated, set};

/// What a field of a property set holds at one stage.
pub trait Stage {
    /// A property whose values evaluate to `T`.
    type Of<T>;
    /// A `color_ramp` property.
    type ColorRamp;
    /// A value derived from another property, not set by the style.
    type Derived<T>;
}

/// Paint as the style sets it, each value with its transition options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transitionable;

/// Paint, in transition from earlier values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transitioning;

/// Paint or layout evaluated at a zoom. A value can still differ by feature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PossiblyEvaluated;

/// Layout, as the style sets it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unevaluated;

/// Layout, evaluated for one feature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Evaluated;

impl Stage for Transitionable {
    type Of<T> = set::Transitionable<PropertyValue<T>>;
    type ColorRamp = set::Transitionable<ColorRampPropertyValue>;
    type Derived<T> = ();
}

impl Stage for Transitioning {
    type Of<T> = set::Transitioning<PropertyValue<T>>;
    type ColorRamp = set::Transitioning<ColorRampPropertyValue>;
    type Derived<T> = set::Transitioning<PropertyValue<T>>;
}

impl Stage for PossiblyEvaluated {
    type Of<T> = evaluated::Evaluated<T>;
    type ColorRamp = evaluated::Evaluated<Color>;
    type Derived<T> = evaluated::Evaluated<T>;
}

impl Stage for Unevaluated {
    type Of<T> = PropertyValue<T>;
    type ColorRamp = ();
    type Derived<T> = ();
}

impl Stage for Evaluated {
    type Of<T> = T;
    type ColorRamp = ();
    type Derived<T> = ();
}

#[cfg(test)]
#[path = "stage_test.rs"]
mod tests;
