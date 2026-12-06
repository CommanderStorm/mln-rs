use mln_style::color::Color;
use mln_style::layer::PaintSet;
use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(default = Color::black())]
    pub gradient: S::ColorRamp,
}

fn paint_set<P: PaintSet>() {}

fn main() {
    paint_set::<Paint>();
}
