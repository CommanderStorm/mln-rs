use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(data_driven, default = 1.0_f32)]
    pub width: S::Of<f32>,
    #[property(integer_zoom, default = 1.0_f32, derived_from = width)]
    pub floor_width: S::Derived<f32>,
    #[property(integer_zoom, default = 1.0_f32, derived_from = floor_width)]
    pub floor_floor_width: S::Derived<f32>,
}

fn main() {}
