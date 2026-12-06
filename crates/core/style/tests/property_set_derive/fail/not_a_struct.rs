use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(PropertySet)]
#[property_set(paint)]
pub enum Paint<S: Stage = Transitionable> {
    Opacity(S::Of<f32>),
}

fn main() {}
