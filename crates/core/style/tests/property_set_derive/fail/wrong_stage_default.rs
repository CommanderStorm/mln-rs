use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(layout)]
pub struct Layout<S: Stage = Transitionable> {
    #[property(default = 0.0_f32)]
    pub sort_key: S::Of<f32>,
}

fn main() {}
