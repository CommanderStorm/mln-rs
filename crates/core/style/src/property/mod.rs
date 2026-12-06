//! How the style's properties work.
//!
//! [`value`], [`expression`] and [`color_ramp`] hold a value as the style
//! sets it, and [`convert`] reads it from style JSON, with legacy functions
//! in [`function`]. [`transition`] moves a value from its old setting to its
//! new one, and [`evaluation`] and [`evaluated`] evaluate it for a frame.
//! [`set`] and [`stage`] group the properties of a layer type, the light or
//! the sky into sets, and [`table`] finds them by their style-spec name.

pub mod color_ramp;
pub mod convert;
pub mod evaluated;
pub mod evaluation;
pub mod expression;
pub mod function;
pub mod set;
pub mod stage;
#[doc(hidden)]
pub mod table;
pub mod transition;
pub mod value;
