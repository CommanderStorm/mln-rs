use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable, T = ()> {
    #[property(default = 1.0_f32)]
    pub opacity: S::Of<f32>,
    pub marker: ::core::marker::PhantomData<T>,
}

fn main() {}
