use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(default = 1.0_f32)]
    pub opacity: f32,
    pub marker: ::core::marker::PhantomData<S>,
}

fn main() {}
