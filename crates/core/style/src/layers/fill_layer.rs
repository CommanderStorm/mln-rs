use crate::layer::{LayerStyle, LayerTypeInfo, SourceKind, StyleLayerType};
use crate::layers::fill_layer_properties::{self, FillLayoutProperties, FillPaintProperties};
use crate::property::table::{PropertyTable, PropertyVisitor};
use crate::property::value::PropertyValue;
use crate::types::LayerBlendType;

/// The `fill` layer type.
pub struct Fill;

impl StyleLayerType for Fill {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "fill", source: SourceKind::Geometry, from_json: true };
    const PROPERTIES: &'static PropertyTable = &fill_layer_properties::PROPERTIES;

    type LayoutProperties = FillLayoutProperties::Unevaluated;
    type PaintProperties = FillPaintProperties::Transitionable;
    type Extra = ();

    fn visit_property<V: PropertyVisitor<LayerStyle<Self>>>(slot: usize, visitor: V) -> Option<V::Output> {
        fill_layer_properties::visit(slot, visitor)
    }

    /// Fills round their corners only in tiles laid out to, so turning
    /// `fill-rounded-corner-distance` on lays them out again. Turning it off
    /// doesn't: rounded tiles draw sharp corners at 0, and a transition
    /// down to 0 moves along their arcs.
    fn paint_lays_out(before: &LayerStyle<Self>, after: &LayerStyle<Self>) -> bool {
        !rounds_corners(before) && rounds_corners(after)
    }

    fn layer_blend(paint: &FillPaintProperties::PossiblyEvaluated) -> LayerBlendType {
        *paint.fill_layer_blend.uniform()
    }
}

/// Whether a fill layer may round its polygons' corners: whether its
/// `fill-rounded-corner-distance` is anything but undefined or 0.
#[must_use]
pub fn rounds_corners(style: &LayerStyle<Fill>) -> bool {
    match &style.paint.fill_rounded_corner_distance.value {
        PropertyValue::Undefined => false,
        PropertyValue::Constant(distance) => *distance > 0.0,
        PropertyValue::Expression(_) => true,
    }
}
