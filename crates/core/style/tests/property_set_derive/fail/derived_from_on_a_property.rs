use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(data_driven, default = 1.0_f32)]
    pub width: S::Of<f32>,
    #[property(data_driven, default = 1.0_f32, derived_from = width)]
    pub gap_width: S::Of<f32>,
}

fn main() {}
