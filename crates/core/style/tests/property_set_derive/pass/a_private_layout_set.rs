use mln_style::layer::LayoutSet;
use mln_style::property::stage::{PropertySet, Stage, Unevaluated};
use mln_style::types::LineCapType;

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(layout)]
struct Layout<S: Stage = Unevaluated> {
    #[property(default = LineCapType::Butt)]
    cap: S::Of<LineCapType>,
    #[property(data_driven, default = 0.0_f32)]
    sort_key: S::Of<f32>,
}

fn layout_set<L: LayoutSet>() {}

fn main() {
    layout_set::<Layout>();
}
