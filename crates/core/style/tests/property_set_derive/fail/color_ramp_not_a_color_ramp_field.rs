use mln_style::color::Color;
use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(color_ramp, default = Color::default())]
    pub gradient: S::Of<Color>,
}

fn main() {}
