use mln_style::property::evaluation::PropertyEvaluationParameters;
use mln_style::property::stage::{PossiblyEvaluated, PropertySet, Stage, Transitionable, Transitioning};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(data_driven, default = 1.0_f32)]
    pub width: S::Of<f32>,
}

fn main() {
    let mut transitioning: Paint<Transitioning> = Paint::default().untransitioned();
    let _: Paint<PossiblyEvaluated> = transitioning.evaluate(&PropertyEvaluationParameters::new(10.0));
}
