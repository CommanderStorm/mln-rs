use crate::layer::{LayerTypeInfo, NoProperties, SourceKind, StyleLayerType};
use crate::layers::heatmap_layer_properties::HeatmapPaintProperties;
use crate::property::stage::Transitionable;

/// The `heatmap` layer type.
pub struct Heatmap;

impl StyleLayerType for Heatmap {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "heatmap", source: SourceKind::Geometry, from_json: true };

    type LayoutProperties = NoProperties;
    type PaintProperties = HeatmapPaintProperties<Transitionable>;
    type Extra = ();
}
