use mln_style::property::stage::{PropertySet, Stage, Unevaluated};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(layout)]
pub struct LayoutProperties<S: Stage = Unevaluated> {
    #[property(data_driven, default = 1.0_f32)]
    pub width: S::Of<f32>,
    #[property(default = 1.0_f32, derived_from = width)]
    pub floor_width: S::Derived<f32>,
}

fn main() {}
