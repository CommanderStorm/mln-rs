//! Registers a layer type of its own, `org.example.dot`, written with
//! `mln_rs::layer` alone, beside the built-in types and `mln_ngon`'s
//! `org.maplibre.ngon`, and parses a style that has a layer of each.

use std::sync::Arc;

use mln_rs::layer::{
    Bucket, BuildCx, Draws, Features, FrameTile, Layer, LayerStyle, LayerTypeInfo, LayerValues, Layout, LayoutCx,
    NoProperties, PrepareCx, PropertyTable, PropertyVisitor, RegisterError, Registry, RegistryBuilder, SourceKind,
    StyleLayerType, Upload, Wire, layer_properties,
};
use mln_rs::mln_style::Style;
use mln_rs::mln_style::error::Error;

layer_properties!(
    /// The paint properties of an `org.example.dot` layer.
    mod paint: paint {
        dot_radius: data_driven f32 = 4.0,
    }
);

/// The style half of `org.example.dot`: a layer of a geometry source, with
/// one paint property.
struct Dot;

impl StyleLayerType for Dot {
    const INFO: LayerTypeInfo =
        LayerTypeInfo { name: "org.example.dot", source: SourceKind::Geometry, from_json: true };
    const PROPERTIES: &'static PropertyTable = &PROPERTIES;

    type LayoutProperties = NoProperties;
    type PaintProperties = paint::Transitionable;
    type Extra = ();

    fn visit_property<V: PropertyVisitor<LayerStyle<Self>>>(slot: usize, visitor: V) -> Option<V::Output> {
        visit(slot, visitor)
    }
}

/// What a tile worker lays out of a tile for `org.example.dot`: the points
/// of the features its filter selects. `#[derive(Wire)]` writes and reads
/// it as it crosses from the worker.
#[derive(Clone, Debug, PartialEq, Wire)]
struct DotBucket {
    points: Vec<[i16; 2]>,
}

impl Bucket for DotBucket {
    fn upload(&mut self, _up: &mut Upload<'_>) {}
}

/// The features of a tile that the filter selects, by index.
struct DotLayout {
    features: Vec<usize>,
}

impl Layout<Dot> for DotLayout {
    type Bucket = DotBucket;

    fn new(cx: &mut LayoutCx<'_, Dot>) -> Result<Self, Error> {
        let source_layer = cx.source_layer()?;
        let context = cx.filter_context();
        let features = cx.select(&source_layer, context).indexes(&source_layer)?;
        Ok(DotLayout { features })
    }

    fn build(self, cx: &mut BuildCx<'_, Dot>) -> Result<Option<DotBucket>, Error> {
        let source_layer = cx.source_layer()?;
        let mut points = Vec::new();
        for i in self.features {
            let geometry = source_layer.feature(i)?.geometry()?;
            points.extend(geometry.iter().flatten().map(|point| [point.x, point.y]));
        }
        Ok((!points.is_empty()).then_some(DotBucket { points }))
    }
}

/// The render half of `org.example.dot`, which draws nothing.
struct DotLayer;

impl Layer for DotLayer {
    type Style = Dot;
    type Input = Features<DotLayout>;
    type Tile = ();

    fn new(_values: &LayerValues<Dot>) -> Self {
        DotLayer
    }

    fn prepare(&mut self, _cx: &mut PrepareCx<'_, '_, Self>, _tiles: &[FrameTile<'_, Self>], _out: &mut Draws) {}
}

/// The built-in types, `org.maplibre.ngon` and `org.example.dot`: the
/// registry that a runtime takes (`mln_rs::Runtime::with_registry`).
fn registry() -> Result<Arc<Registry>, RegisterError> {
    let mut builder = RegistryBuilder::new();
    mln_rs::mln_builtins::register_builtins(&mut builder)?;
    mln_ngon::register(&mut builder)?;
    builder.add_layer_type::<DotLayer>()?;
    Ok(builder.build())
}

const STYLE: &str = r#"{
    "version": 8,
    "sources": {"points": {"type": "geojson", "data": {"type": "Point", "coordinates": [0, 0]}}},
    "layers": [
        {"id": "ngons", "type": "org.maplibre.ngon", "source": "points", "paint": {"ngon-corners": 6}},
        {"id": "dots", "type": "org.example.dot", "source": "points", "paint": {"dot-radius": 3}}
    ]
}"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let registry = registry()?;
    let style = Style::from_json(registry.style(), STYLE)?;
    for id in ["ngons", "dots"] {
        let layer = style.layer(id).ok_or("a layer is missing")?;
        println!("{id}: {}", layer.info().name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_style_has_a_layer_of_each_type() {
        let registry = registry().unwrap();
        let style = Style::from_json(registry.style(), STYLE).unwrap();
        let dots = LayerStyle::<Dot>::recover(style.layer("dots").unwrap().style()).unwrap();
        assert_eq!(Some(&3.0), dots.paint.dot_radius.value.as_constant());
        assert!(LayerStyle::<mln_ngon::Ngon>::recover(style.layer("ngons").unwrap().style()).is_some());
    }

    #[test]
    fn a_bucket_reads_back_what_it_writes() {
        use mln_rs::layer::{Reader, Writer};

        let bucket = DotBucket { points: vec![[0, 0], [-8, 4096]] };
        let mut writer = Writer::new();
        bucket.write(&mut writer);
        let bytes = writer.finish().unwrap();
        assert_eq!(Some(bucket), DotBucket::read(&mut Reader::new(&bytes)));
    }
}
