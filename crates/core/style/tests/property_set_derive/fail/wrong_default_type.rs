use mln_style::color::Color;
use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(default = Color::black())]
    pub opacity: S::Of<f32>,
}

fn main() {}
