use mln_style::expression::EvaluationContext;
use mln_style::property::evaluation::PropertyEvaluationParameters;
use mln_style::property::stage::{PossiblyEvaluated, PropertySet, Stage, Unevaluated, Values};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(layout)]
pub struct Layout<S: Stage = Unevaluated> {
    #[property(data_driven, default = 0.0_f32)]
    pub sort_key: S::Of<f32>,
}

fn main() {
    let possibly_evaluated: Layout<PossiblyEvaluated> =
        Layout::default().evaluate(&PropertyEvaluationParameters::new(10.0));
    let _: Layout<Values> = possibly_evaluated.evaluate_all(&EvaluationContext::new(10.0));
}
