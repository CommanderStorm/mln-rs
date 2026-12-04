use crate::collections::VecSet;
use crate::expression::Dependency;
use crate::layer::{LayerStyle, LayerTypeInfo, SourceKind, StyleLayerType};
use crate::layers::fill_extrusion_layer_properties::{
    self, FillExtrusionLayoutProperties, FillExtrusionPaintProperties,
};
use crate::property::table::{PropertyTable, PropertyVisitor};
use crate::property::value::StyleValue as _;

/// The `fill-extrusion` layer type.
pub struct FillExtrusion;

impl StyleLayerType for FillExtrusion {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "fill-extrusion", source: SourceKind::Geometry, from_json: true };
    const PROPERTIES: &'static PropertyTable = &fill_extrusion_layer_properties::PROPERTIES;

    type LayoutProperties = FillExtrusionLayoutProperties::Unevaluated;
    type PaintProperties = FillExtrusionPaintProperties::Transitionable;
    type Extra = ();

    fn visit_property<V: PropertyVisitor<LayerStyle<Self>>>(slot: usize, visitor: V) -> Option<V::Output> {
        fill_extrusion_layer_properties::visit(slot, visitor)
    }

    /// A color by `["elevation"]` is laid out up to each extrusion's height,
    /// so a change of the height lays it out again.
    fn paint_lays_out(a: &LayerStyle<Self>, b: &LayerStyle<Self>) -> bool {
        let by_elevation = |style: &LayerStyle<Self>| {
            style.paint.fill_extrusion_color.value.dependencies().intersects(Dependency::ELEVATION)
        };
        (by_elevation(a) || by_elevation(b))
            && a.paint.fill_extrusion_height.value != b.paint.fill_extrusion_height.value
    }

    /// The height's, which a color by `["elevation"]` is laid out up to.
    fn paint_layout_global_state_refs(style: &LayerStyle<Self>) -> Option<&VecSet<String>> {
        let by_elevation = style.paint.fill_extrusion_color.value.dependencies().intersects(Dependency::ELEVATION);
        by_elevation.then(|| style.paint.fill_extrusion_height.value.global_state_refs()).flatten()
    }

    /// The height's host-dependent functions, when color reads `["elevation"]`.
    fn paint_layout_host_function_refs(style: &LayerStyle<Self>) -> Option<&VecSet<String>> {
        let by_elevation = style.paint.fill_extrusion_color.value.dependencies().intersects(Dependency::ELEVATION);
        by_elevation.then(|| style.paint.fill_extrusion_height.value.host_function_refs()).flatten()
    }
}
