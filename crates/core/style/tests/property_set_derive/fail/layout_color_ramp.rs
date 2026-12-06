use mln_style::property::stage::{PropertySet, Stage, Unevaluated};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(layout)]
pub struct LayoutProperties<S: Stage = Unevaluated> {
    #[property(default = mln_style::color::Color::default())]
    pub gradient: S::ColorRamp,
}

fn main() {}
