use mln_style::property::stage::{PropertySet, Stage};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage> {
    #[property(default = 1.0_f32)]
    pub opacity: S::Of<f32>,
}

fn main() {}
