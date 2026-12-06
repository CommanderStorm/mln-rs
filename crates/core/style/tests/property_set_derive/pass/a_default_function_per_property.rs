use mln_style::property::stage::{PropertySet, Stage, Transitionable, Unevaluated};
use mln_style::types::LineCapType;

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(default = 0.5_f32)]
    pub opacity: S::Of<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(layout)]
pub struct Layout<S: Stage = Unevaluated> {
    #[property(default = LineCapType::Round)]
    pub cap: S::Of<LineCapType>,
}

fn main() {
    assert_eq!(Paint::default_opacity(), 0.5);
    assert_eq!(Layout::default_cap(), LineCapType::Round);
}
