use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(integer_zoom, default = 1.0_f32)]
    pub floor_width: S::Derived<f32>,
}

fn main() {}
