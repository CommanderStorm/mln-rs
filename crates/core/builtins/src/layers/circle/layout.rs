// The layout keeps the indices (and sort keys) of the features its filter
// accepted and gets the features again from the source layer when it
// builds the bucket.

use mln_engine::MapMode;
use mln_engine::layer::{BuildCx, Layout, LayoutCx};
use mln_style::StyleValue as _;
use mln_style::constants::EXTENT;
use mln_style::error::Error;
use mln_style::expression::EvaluationContext;
use mln_style::geometry::Point;
use mln_style::layers::Circle;

use crate::layers::circle::bucket::{CircleBucket, CircleLayoutVertex};
use crate::layers::segments::{Indexed, add_point_quads};
use crate::layers::sort_by_sort_key;

/// A feature the filter accepted, by index (see the file comment).
#[derive(Clone, Copy, Debug)]
pub(crate) struct CircleFeature {
    pub(crate) i: usize,
    pub(crate) sort_key: f32,
}

/// The features a tile's circles draw, in `circle-sort-key` order.
pub(crate) struct CircleLayout {
    pub(crate) features: Vec<CircleFeature>,
}

impl Layout<Circle> for CircleLayout {
    type Bucket = CircleBucket;

    fn new(cx: &mut LayoutCx<'_, Circle>) -> Result<Self, Error> {
        let zoom = cx.zoom();
        let canonical = cx.tile().canonical;
        let world = cx.world();
        let unevaluated_layout = &cx.layers()[0].style.layout;
        let sort_features_by_key = !unevaluated_layout.circle_sort_key.is_undefined();
        let layout = unevaluated_layout.evaluate(&cx.parameters());
        let sort_key_property = &layout.circle_sort_key;

        let mut features: Vec<CircleFeature> = Vec::new();
        let tile_layer = cx.source_layer()?;
        let context = cx.filter_context();
        let selection = cx.select(&tile_layer, context);
        for i in 0..tile_layer.len() {
            if !selection.may_select(i) {
                continue;
            }
            let feature = tile_layer.feature(i)?;
            if !selection.selects(&feature) {
                continue;
            }
            let sort_key = if sort_features_by_key {
                sort_key_property.evaluate(
                    &EvaluationContext::with_zoom_feature(zoom, Some(&feature))
                        .with_canonical_tile_id(Some(&canonical))
                        .with_world(Some(world)),
                )
            } else {
                0.0
            };
            features.push(CircleFeature { i, sort_key });
        }
        if sort_features_by_key {
            sort_by_sort_key(&mut features, |f| f.sort_key);
        }

        Ok(CircleLayout { features })
    }

    fn build(self, cx: &mut BuildCx<'_, Circle>) -> Result<Option<CircleBucket>, Error> {
        let source_layer = cx.source_layer()?;
        let mut bucket = CircleBucket { paint_property_binders: cx.binders(), ..CircleBucket::default() };
        let mode = cx.mode();

        for circle_feature in &self.features {
            let i = circle_feature.i;
            let feature = source_layer.feature(i)?;
            let geometry = feature.geometry()?;

            // A map of many tiles leaves the points outside the tile to the
            // tiles they're in, so that a circle that several tiles hold in
            // their buffers draws once. A tile image draws them all, so that
            // circles from a neighbouring tile aren't cut off at its edge.
            let in_tile =
                |p: &&Point<i16>| (0..EXTENT).contains(&i32::from(p.x)) && (0..EXTENT).contains(&i32::from(p.y));
            let points = geometry.iter().flatten().filter(|p| mode == MapMode::Tile || in_tile(p)).copied();
            let mut triangles = Indexed { indexes: bucket.triangles.get_mut(), segments: &mut bucket.segments };
            add_point_quads(bucket.vertices.get_mut(), &mut triangles, points, |a1| CircleLayoutVertex { a1 });
            cx.populate(&mut bucket.paint_property_binders, i, &feature, bucket.vertices.len(), None, None);

            cx.index(i, &geometry);
        }

        Ok((!bucket.segments.is_empty()).then_some(bucket))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use geo_types::Geometry;
    use mln_engine::bench::TileLayout;
    use mln_engine::tile::TileData;
    use mln_style::Style;
    use mln_style::feature::{Feature, Identifier, PropertyMap, Value};
    use serde_json::json;

    use super::*;

    /// The order a circle layer with `circle-sort-key` set to `sort_key`
    /// draws three points ranked 2, 0 and 1, by their index.
    fn order(sort_key: Option<serde_json::Value>) -> Vec<usize> {
        let mut layer = json!({ "id": "circle", "type": "circle", "source": "source" });
        if let Some(sort_key) = sort_key {
            layer["layout"]["circle-sort-key"] = sort_key;
        }
        let style = json!({
            "version": 8,
            "sources": {"source": {"type": "vector", "tiles": ["tiles"]}},
            "layers": [layer],
        });
        let registry = crate::registry();
        let style = Style::from_json(registry.style(), &style.to_string()).expect("the style");
        let features = [2.0, 0.0, 1.0]
            .into_iter()
            .enumerate()
            .map(|(i, rank)| Feature {
                geometry: Some(Geometry::Point(geo_types::Point::new((i as i16 + 1) * 100, 100))),
                properties: Arc::new(PropertyMap::from_iter([("rank".to_owned(), Value::Double(rank))])),
                id: Identifier::Null,
            })
            .collect();
        let data = TileData::Features(Arc::new(features));
        let layout =
            TileLayout::new(&registry, &style, "source", |_| true, (0, 0, 0), &data, |_| None).expect("a layout");
        let laid_out = layout.run(data).expect("the layout's buckets");
        let bucket = laid_out.bucket::<CircleBucket>("circle").expect("a circle bucket");
        // Each point's quad stores its x twice over, four vertices in a row.
        let mut order: Vec<usize> = bucket.vertices.data().iter().map(|v| (v.a1[0] / 2 / 100 - 1) as usize).collect();
        order.dedup();
        order
    }

    #[test]
    fn circles_draw_in_sort_key_order() {
        // Without a key, circles draw in source order; features whose set
        // keys tie draw in reverse source order.
        let cases = [
            ("undefined", None, [0, 1, 2]),
            ("constant", Some(json!(5)), [2, 1, 0]),
            ("zoom-dependent", Some(json!(["step", ["zoom"], 5, 10, 10])), [2, 1, 0]),
            ("data-driven", Some(json!(["number", ["get", "rank"]])), [1, 2, 0]),
        ];
        for (name, sort_key, expected) in cases {
            assert_eq!(order(sort_key), expected, "{name}");
        }
    }

    #[test]
    fn tile_dependent_circle_sort_key_receives_canonical_tile_id() {
        use mln_style::expression::functions::Params;
        use mln_style::expression::{
            Dependency, DynamicEvaluator, DynamicOverload, EvaluationError, EvaluationResult, Expr, Type,
            Value as ExprValue,
        };

        #[derive(Debug)]
        struct TileSign;
        impl DynamicEvaluator for TileSign {
            fn evaluate(&self, _args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
                let id = cx.canonical.ok_or_else(|| EvaluationError::new("missing canonical tile"))?;
                Ok(ExprValue::Number(if id.x == 0 { 1.0 } else { -1.0 }))
            }
        }

        let mut builder = mln_engine::RegistryBuilder::new();
        crate::register_builtins(&mut builder).unwrap();
        builder
            .functions_mut()
            .add_dynamic(
                "test:tile-sign",
                vec![DynamicOverload {
                    result: Type::Number,
                    params: Params::Fixed(vec![]),
                    dependencies: Dependency::TILE,
                    eval: Arc::new(TileSign),
                }],
            )
            .unwrap();
        let registry = builder.build();
        let style = json!({
            "version": 8,
            "sources": {"source": {"type": "vector", "tiles": ["tiles"]}},
            "layers": [{
                "id": "circle",
                "type": "circle",
                "source": "source",
                "layout": {"circle-sort-key": ["*", ["get", "rank"], ["test:tile-sign"]]}
            }],
        });
        let style = Style::from_json(registry.style(), &style.to_string()).expect("the style");
        let features: Vec<_> = [2.0, 0.0, 1.0]
            .into_iter()
            .enumerate()
            .map(|(i, rank)| Feature {
                geometry: Some(Geometry::Point(geo_types::Point::new((i as i16 + 1) * 100, 100))),
                properties: Arc::new(PropertyMap::from_iter([("rank".to_owned(), Value::Double(rank))])),
                id: Identifier::Null,
            })
            .collect();

        let order_for_tile = |tile: (u8, u32, u32)| {
            let data = TileData::Features(Arc::new(features.clone()));
            let layout =
                TileLayout::new(&registry, &style, "source", |_| true, tile, &data, |_| None).expect("a layout");
            let laid_out = layout.run(data).expect("the layout's buckets");
            let bucket = laid_out.bucket::<CircleBucket>("circle").expect("a circle bucket");
            let mut order: Vec<usize> =
                bucket.vertices.data().iter().map(|v| (v.a1[0] / 2 / 100 - 1) as usize).collect();
            order.dedup();
            order
        };
        assert_eq!(order_for_tile((2, 0, 0)), [1, 2, 0]);
        assert_eq!(order_for_tile((2, 1, 0)), [0, 2, 1]);
    }
}
