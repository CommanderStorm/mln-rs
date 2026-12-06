use mln_style::layer::PaintSet;
use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<Stg: Stage = Transitionable> {
    #[property(data_driven, default = 1.0_f32)]
    pub width: Stg::Of<f32>,
}

fn paint_set<P: PaintSet>() {}

fn main() {
    paint_set::<Paint>();
}
