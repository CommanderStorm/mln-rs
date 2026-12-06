use crate::layer::{LayerTypeInfo, NoProperties, SourceKind, StyleLayerType};
use crate::layers::hillshade_layer_properties::HillshadePaintProperties;

/// The `hillshade` layer type.
pub struct Hillshade;

impl StyleLayerType for Hillshade {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "hillshade", source: SourceKind::RasterDem, from_json: true };

    type LayoutProperties = NoProperties;
    type PaintProperties = HillshadePaintProperties::Transitionable;
    type Extra = ();
}
