use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint, layer = Dot)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(default = 1.0_f32)]
    pub opacity: S::Of<f32>,
}

fn main() {}
