use mln_style::property::stage::PropertySet;

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint {
    #[property(default = 1.0_f32)]
    pub opacity: f32,
}

fn main() {}
