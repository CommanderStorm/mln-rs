use mln_style::color::Color;
use mln_style::expression::Image;
use mln_style::layer::PaintSet;
use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(constant, default = 1.0_f32)]
    pub opacity: S::Of<f32>,
    #[property(data_driven, default = 1.0_f32)]
    pub width: S::Of<f32>,
    #[property(integer_zoom, default = 0.0_f32)]
    pub offset: S::Of<f32>,
    #[property(cross_faded, default = Image::default())]
    pub pattern: S::Of<Image>,
    #[property(cross_faded_data_driven, default = Image::default())]
    pub fill_pattern: S::Of<Image>,
    #[property(cross_faded_or_data_driven, default = Vec::new())]
    pub dasharray: S::Of<Vec<f32>>,
    #[property(color_ramp, default = Color::default())]
    pub gradient: S::ColorRamp,
    #[property(integer_zoom, default = 1.0_f32, derived_from = width)]
    pub floor_width: S::Derived<f32>,
}

fn paint_set<P: PaintSet>() {}

fn main() {
    paint_set::<Paint>();
}
