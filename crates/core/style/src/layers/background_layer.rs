use crate::layer::{LayerTypeInfo, NoProperties, SourceKind, StyleLayerType};
use crate::layers::background_layer_properties::BackgroundPaintProperties;
use crate::property::stage::Transitionable;

/// The `background` layer type.
pub struct Background;

impl StyleLayerType for Background {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "background", source: SourceKind::None, from_json: true };

    type LayoutProperties = NoProperties;
    type PaintProperties = BackgroundPaintProperties<Transitionable>;
    type Extra = ();
}
