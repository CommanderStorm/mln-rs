use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(default = 1.0_f32)]
    pub opacity: S::Of<f32>,
    #[property(name = "opacity", default = 1.0_f32)]
    pub other_opacity: S::Of<f32>,
}

fn main() {}
