use crate::layer::{LayerTypeInfo, SourceKind, StyleLayerType};
use crate::layers::line_layer_properties::{LineLayoutProperties, LinePaintProperties};
use crate::property::stage::{PossiblyEvaluated, Transitionable, Unevaluated};
use crate::types::LayerBlendType;

/// The `line` layer type.
pub struct Line;

impl StyleLayerType for Line {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "line", source: SourceKind::Geometry, from_json: true };

    type LayoutProperties = LineLayoutProperties<Unevaluated>;
    type PaintProperties = LinePaintProperties<Transitionable>;
    type Extra = ();

    fn layer_blend(paint: &LinePaintProperties<PossiblyEvaluated>) -> LayerBlendType {
        *paint.line_layer_blend.uniform()
    }
}
