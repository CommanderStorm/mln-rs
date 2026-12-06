use crate::layer::{LayerTypeInfo, SourceKind, StyleLayerType};
use crate::layers::circle_layer_properties::{CircleLayoutProperties, CirclePaintProperties};
use crate::property::stage::{Transitionable, Unevaluated};

/// The `circle` layer type.
pub struct Circle;

impl StyleLayerType for Circle {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "circle", source: SourceKind::Geometry, from_json: true };

    type LayoutProperties = CircleLayoutProperties<Unevaluated>;
    type PaintProperties = CirclePaintProperties<Transitionable>;
    type Extra = ();
}
