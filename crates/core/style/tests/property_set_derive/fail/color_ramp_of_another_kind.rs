use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(data_driven, default = mln_style::color::Color::default())]
    pub gradient: S::ColorRamp,
}

fn main() {}
