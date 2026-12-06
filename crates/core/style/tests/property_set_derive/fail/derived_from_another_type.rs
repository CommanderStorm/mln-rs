use mln_style::color::Color;
use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(data_driven, default = Color::black())]
    pub color: S::Of<Color>,
    #[property(integer_zoom, default = 1.0_f32, derived_from = color)]
    pub floor_width: S::Derived<f32>,
}

fn main() {}
