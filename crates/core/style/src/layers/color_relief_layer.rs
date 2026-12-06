use crate::layer::{LayerTypeInfo, NoProperties, SourceKind, StyleLayerType};
use crate::layers::color_relief_layer_properties::ColorReliefPaintProperties;
use crate::property::stage::Transitionable;

/// The `color-relief` layer type.
pub struct ColorRelief;

impl StyleLayerType for ColorRelief {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "color-relief", source: SourceKind::RasterDem, from_json: true };

    type LayoutProperties = NoProperties;
    type PaintProperties = ColorReliefPaintProperties<Transitionable>;
    type Extra = ();
}
