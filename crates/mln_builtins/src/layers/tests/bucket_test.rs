use std::borrow::Cow;
use std::sync::Arc;

use approx::assert_abs_diff_eq;
use geometry::Point;
use mln_engine::draw::{DrawRange, Resources};
use mln_engine::layer::binders::{LayerBinders, PaintBinders as _, PatternLayerMap};
use mln_engine::layer::{
    Bucket, BucketGeometry, EvaluatedLayer, Upload, bucket_indexes, bucket_vertices, paint_vertices,
};
use mln_engine::text::atlas::ImagePositions;
use mln_engine::tile::OverscaledTileID;
use mln_style::PropertyEvaluationParameters;
use mln_style::collections::VecMap;
use mln_style::conversion::{Convertible, Error as ConversionError};
use mln_style::crs::WorldMapping;
use mln_style::feature::{GeometryCollection, GeometryTileFeature, Identifier, PropertyMap, Value};
use mln_style::geometry::FeatureType;
use mln_style::layer::{LayerStyle, convert_layer};
use mln_style::layers::fill_extrusion_layer_properties::FillExtrusionLayoutProperties;
use mln_style::layers::fill_layer_properties::FillPaintProperties;
use mln_style::layers::line_layer_properties::LineLayoutProperties;
use mln_style::layers::symbol_layer_properties::SymbolLayoutProperties;
use mln_style::layers::{Fill, Line};
use mln_style::property::evaluated::Evaluated;
use mln_style::property::value::PropertyValue;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;
use tracing::Level;

use super::fixture_log::FixtureLog;
use super::with_resources;
use crate::layers::circle::bucket::CircleBucket;
use crate::layers::fill::bucket::FillBucket;
use crate::layers::fill_extrusion::bucket::{FillExtrusionBucket, tile_units_per_meter};
use crate::layers::line::bucket::LineBucket;
use crate::layers::line::mesh::LineLayoutVertex;
use crate::layers::segments::SegmentBase;
use crate::layers::symbol::bucket::{SymbolBucket, SymbolBucketStyle, SymbolLayoutFlags};
use crate::layers::symbol::instance::SymbolInstancePools;
use crate::layers::tessellator::Tessellator;

struct StubGeometryTileFeature {
    properties: PropertyMap,
    id: Identifier,
    type_: FeatureType,
    geometry: GeometryCollection,
}

impl GeometryTileFeature for StubGeometryTileFeature {
    fn feature_type(&self) -> FeatureType {
        self.type_
    }
    fn value(&self, key: &str) -> Option<Value> {
        self.properties.get(key).cloned()
    }
    fn id(&self) -> Identifier {
        self.id.clone()
    }
    fn geometries(&self) -> Result<Cow<'_, GeometryCollection>, mln_style::error::Error> {
        Ok(Cow::Borrowed(&self.geometry))
    }
}

fn feature(type_: FeatureType, geometry: &GeometryCollection) -> StubGeometryTileFeature {
    StubGeometryTileFeature { properties: PropertyMap::new(), id: Identifier::Null, type_, geometry: geometry.clone() }
}

fn collection(rings: &[&[(i16, i16)]]) -> GeometryCollection {
    GeometryCollection::from(
        rings.iter().map(|ring| ring.iter().map(|(x, y)| Point::new(*x, *y)).collect::<Vec<_>>()).collect::<Vec<_>>(),
    )
}

/// Uploads `bucket`, keeping its geometry in `geometry`, through `res`.
fn upload(bucket: &mut impl Bucket, geometry: &mut BucketGeometry, res: &mut Resources<'_>) {
    bucket.upload(&mut Upload::geometry(geometry, &[], res));
}

/// What a bucket's layout does with each of its features: adds its geometry
/// and writes its paint values.
trait AddFeature {
    #[expect(clippy::too_many_arguments, reason = "the feature and what the layout lays it out with")]
    fn add_feature(
        &mut self,
        feature: &dyn GeometryTileFeature,
        geometry: &GeometryCollection,
        positions: &ImagePositions,
        patterns: &PatternLayerMap,
        index: usize,
        canonical: &CanonicalTileID,
        tessellator: &mut Tessellator,
    );
}

impl AddFeature for FillBucket {
    fn add_feature(
        &mut self,
        feature: &dyn GeometryTileFeature,
        geometry: &GeometryCollection,
        positions: &ImagePositions,
        patterns: &PatternLayerMap,
        index: usize,
        canonical: &CanonicalTileID,
        tessellator: &mut Tessellator,
    ) {
        self.add_geometry(geometry, canonical, tessellator);
        let length = self.vertices.len();
        self.paint_property_binders.populate(
            feature,
            length,
            index,
            positions,
            Some(patterns),
            canonical,
            &WorldMapping::default(),
            &mln_style::expression::Value::Null,
        );
    }
}

impl AddFeature for FillExtrusionBucket {
    fn add_feature(
        &mut self,
        feature: &dyn GeometryTileFeature,
        geometry: &GeometryCollection,
        positions: &ImagePositions,
        patterns: &PatternLayerMap,
        index: usize,
        canonical: &CanonicalTileID,
        tessellator: &mut Tessellator,
    ) {
        self.add_geometry(geometry, canonical, tessellator);
        let length = self.vertices.len();
        self.paint_property_binders.populate(
            feature,
            length,
            index,
            positions,
            Some(patterns),
            canonical,
            &WorldMapping::default(),
            &mln_style::expression::Value::Null,
        );
    }
}

impl AddFeature for LineBucket {
    fn add_feature(
        &mut self,
        feature: &dyn GeometryTileFeature,
        geometry: &GeometryCollection,
        positions: &ImagePositions,
        patterns: &PatternLayerMap,
        index: usize,
        canonical: &CanonicalTileID,
        tessellator: &mut Tessellator,
    ) {
        for line in geometry.iter() {
            self.add_geometry(line, feature, canonical, &WorldMapping::default(), tessellator);
        }
        let length = self.vertices.len();
        self.paint_property_binders.populate(
            feature,
            length,
            index,
            positions,
            Some(patterns),
            canonical,
            &WorldMapping::default(),
            &mln_style::expression::Value::Null,
        );
    }
}

/// A line bucket of a tile at zoom 10 for `layout`, of no layers.
fn empty_line_bucket(layout: LineLayoutProperties::PossiblyEvaluated) -> LineBucket {
    let tile = OverscaledTileID::new(10, 0, CanonicalTileID::new(10, 0, 0));
    LineBucket::new(layout, LayerBinders::default(), tile, SubdivisionGranularitySetting::none())
}

// gtest: Buckets.CircleBucket
#[test]
fn circle_bucket() {
    // A bucket uploads once, until it changes.
    let mut bucket = CircleBucket::default();

    with_resources(|res| {
        upload(&mut bucket, &mut BucketGeometry::default(), res);
    });
}

// gtest: Buckets.SymbolBucket
#[test]
fn symbol_bucket() {
    let layout = Arc::new(SymbolLayoutProperties::PossiblyEvaluated::default());
    let (instances, pools) = (Vec::new(), SymbolInstancePools::default());
    let mut bucket = SymbolBucket::new(
        SymbolBucketStyle {
            layout,
            paint_properties: &VecMap::new(),
            text_size: &PropertyValue::Constant(16.0),
            icon_size: &PropertyValue::Constant(1.0),
            zoom: 0.0,
            tile_pixel_ratio: 1.0,
            leader_id: Arc::from("test"),
        },
        SymbolLayoutFlags::default(),
        instances,
        pools,
        Vec::new(),
    );
    assert!(!bucket.has_icon_data());
    assert!(!bucket.has_sdf_icon_data());
    assert!(!bucket.has_text_data());
    assert!(!bucket.has_data());

    bucket.state.text.triangles.segments.push(SegmentBase::new(0, 0));
    assert!(bucket.has_text_data());
    assert!(bucket.has_data());

    with_resources(|res| {
        upload(&mut bucket, &mut BucketGeometry::default(), res);
    });
}

// gtest: Buckets.FillBucket
#[test]
fn fill_bucket() {
    let mut bucket = FillBucket::new(LayerBinders::default(), SubdivisionGranularitySetting::none());
    assert!(!bucket.has_data());

    let polygon = collection(&[&[(0, 0), (0, 1), (1, 1)]]);
    bucket.add_feature(
        &feature(FeatureType::Polygon, &polygon),
        &polygon,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        0,
        &CanonicalTileID::new(0, 0, 0),
        &mut Tessellator::default(),
    );
    assert!(bucket.has_data());

    with_resources(|res| {
        upload(&mut bucket, &mut BucketGeometry::default(), res);
    });
}

/// The vertices of a fill-extrusion bucket of `tile` holding `polygon`
/// extruded with `fill-extrusion-rounded-corner-distance` set to `meters`.
fn fill_extrusion_vertex_count(polygon: &GeometryCollection, meters: f32, tile: CanonicalTileID) -> usize {
    let layout = FillExtrusionLayoutProperties::PossiblyEvaluated {
        fill_extrusion_rounded_corner_distance: Evaluated::Constant(meters),
    };
    let mut bucket = FillExtrusionBucket::new(layout, LayerBinders::default(), SubdivisionGranularitySetting::none());
    bucket.add_feature(
        &feature(FeatureType::Polygon, polygon),
        polygon,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        0,
        &tile,
        &mut Tessellator::default(),
    );
    assert!(bucket.has_data());
    bucket.vertices.len()
}

#[test]
fn fill_extrusion_bucket_rounds_corners_in_meters() {
    let square = collection(&[&[(0, 0), (1000, 0), (1000, 1000), (0, 1000), (0, 0)]]);
    let z16 = CanonicalTileID::new(16, 32768, 32768);

    // A ring of n points has n vertices, each the roof's and a wall's.
    assert_eq!(fill_extrusion_vertex_count(&square, 0.0, z16), 5);
    // Rounding replaces each of the 4 corners with 4 points.
    assert_eq!(fill_extrusion_vertex_count(&square, 2.0, z16), 17);
    // At z0 a tile unit is about 5 km, and 2 m rounds to nothing.
    assert_eq!(fill_extrusion_vertex_count(&square, 2.0, CanonicalTileID::new(0, 0, 0)), 5);
}

#[test]
fn fill_extrusion_walls_on_clip_lines_leave_the_pattern_where_it_was() {
    // The edge from (-64, 100) to (-64, 0) is a clip line, and has no wall
    // to wrap the pattern around: the wall after it starts where the one
    // before it ended.
    let square = collection(&[&[(100, 100), (-64, 100), (-64, 0), (100, 0), (100, 100)]]);
    let layout = FillExtrusionLayoutProperties::PossiblyEvaluated {
        fill_extrusion_rounded_corner_distance: Evaluated::Constant(0.0),
    };
    let mut bucket = FillExtrusionBucket::new(layout, LayerBinders::default(), SubdivisionGranularitySetting::none());
    bucket.add_feature(
        &feature(FeatureType::Polygon, &square),
        &square,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        0,
        &CanonicalTileID::new(16, 32768, 32768),
        &mut Tessellator::default(),
    );
    let edge_distances: Vec<u16> = bucket.vertices.get_mut().iter().map(|v| v.a2[1]).collect();
    assert_eq!(edge_distances, [0, 164, 164, 328, 428]);
}

#[test]
fn fill_extrusion_bucket_skips_polygons_rounded_off_the_tile() {
    // Only the corner at (0, 100) is on the tile, and rounding cuts it off.
    let triangle = collection(&[&[(0, 100), (-10, 90), (-10, 110), (0, 100)]]);
    let layout = FillExtrusionLayoutProperties::PossiblyEvaluated {
        fill_extrusion_rounded_corner_distance: Evaluated::Constant(100.0),
    };
    let mut bucket = FillExtrusionBucket::new(layout, LayerBinders::default(), SubdivisionGranularitySetting::none());
    bucket.add_feature(
        &feature(FeatureType::Polygon, &triangle),
        &triangle,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        0,
        &CanonicalTileID::new(16, 32768, 32768),
        &mut Tessellator::default(),
    );
    assert!(!bucket.has_data());
}

#[test]
fn tile_units_per_meter_grows_with_zoom_and_latitude() {
    // A z16 tile at the equator spans about 611 m.
    let equator = tile_units_per_meter(&CanonicalTileID::new(16, 32768, 32768));
    assert_abs_diff_eq!(equator, 8192.0 / 611.5, epsilon = 0.01);
    assert_abs_diff_eq!(tile_units_per_meter(&CanonicalTileID::new(17, 65536, 65536)) / equator, 2.0, epsilon = 1e-3);
    // Near 60° N a meter is twice as many units.
    let north = tile_units_per_meter(&CanonicalTileID::new(16, 32768, 19031));
    assert_abs_diff_eq!(north / equator, 2.0, epsilon = 0.01);
}

/// A fill bucket whose "fill-color" is the given data-driven expression, with
/// one polygon.
fn data_driven_fill_bucket(fill_color: &serde_json::Value) -> FillBucket {
    let json = serde_json::json!({"type": "fill", "id": "fill", "source": "s", "paint": {"fill-color": fill_color}});
    let mut error = ConversionError::default();
    let layer = convert_layer(crate::registry().style(), &Convertible::from(&json), &mut error)
        .unwrap_or_else(|| panic!("{}", error.message));
    let evaluated = FillPaintProperties::PossiblyEvaluated {
        fill_color: Evaluated::PerFeature {
            expression: LayerStyle::<Fill>::recover_ref(&**layer.style())
                .expect("fill layer")
                .paint
                .fill_color
                .value
                .as_expression()
                .unwrap()
                .clone(),
            default: FillPaintProperties::Defaults::fill_color(),
        },
        ..FillPaintProperties::PossiblyEvaluated::default()
    };
    let properties = Arc::new(EvaluatedLayer::<Fill>::with_paint(
        LayerStyle::recover(layer.style()).unwrap(),
        evaluated,
        crate::registry().layer_type("fill").expect("the fill layer type"),
    ));
    let binders = LayerBinders::new(&[properties], 5.0);
    let mut bucket = FillBucket::new(binders, SubdivisionGranularitySetting::none());

    let polygon = collection(&[&[(0, 0), (0, 1), (1, 1)]]);
    let mut feature = feature(FeatureType::Polygon, &polygon);
    feature.properties.insert("c".to_owned(), Value::String("red".to_owned()));
    bucket.add_feature(
        &feature,
        &polygon,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        0,
        &CanonicalTileID::new(0, 0, 0),
        &mut Tessellator::default(),
    );
    bucket
}

// gtest: Buckets.FillBucketFreesCpuGeometryAfterUpload
#[test]
fn fill_bucket_frees_cpu_geometry_after_upload() {
    let mut bucket = data_driven_fill_bucket(&serde_json::json!(["to-color", ["get", "c"]]));
    let vertex_count = bucket.vertices.len();
    let index_count = bucket.triangles.len();
    assert!(vertex_count > 0);
    assert!(index_count > 0);

    with_resources(|res| {
        // The bucket's upload moves its data to the context's stores, which
        // hold it until it is uploaded.
        let mut geometry = BucketGeometry::default();
        upload(&mut bucket, &mut geometry, res);
        let vertices = bucket_vertices(&geometry, &bucket.vertices).expect("moved");
        assert!(bucket.vertices.data().is_empty());
        assert_eq!(bucket.vertices.len(), vertex_count);
        let stored = res.test_vertex_bytes(&vertices).expect("stored");
        assert_eq!(stored.len(), vertex_count * size_of::<crate::layers::fill::bucket::FillLayoutVertex>());

        // A draw's upload writes them to buffers.
        let buffer = res.test_upload_vertices(&vertices).expect("a buffer");
        let triangles = bucket_indexes(&geometry, &bucket.triangles).expect("moved");
        let (triangles_buffer, kept, len) = res.test_upload_indexes(&triangles);

        // The CPU copies are gone, the counts that draws are built from
        // are not.
        assert!(!res.test_vertices_need_upload(&vertices));
        assert!(res.test_vertex_bytes(&vertices).is_some_and(<[u8]>::is_empty));
        assert_eq!(vertices.count(), vertex_count);
        assert!(!kept);
        assert_eq!(len, index_count);
        assert_eq!(bucket.triangles.len(), index_count);

        // A second draw over the same bucket shares the vertices and the
        // buffer without reading the data.
        let again = bucket_vertices(&geometry, &bucket.vertices).expect("moved");
        assert_eq!(vertices, again);
        let indexes = bucket_indexes(&geometry, &bucket.triangles).expect("moved");
        assert_eq!(indexes, triangles);
        assert!(triangles_buffer.is_some() && res.test_upload_indexes(&indexes).0 == triangles_buffer);
        let reused = res.test_upload_vertices(&again).expect("a buffer");
        assert_eq!(buffer, reused);

        // Data-driven paint values are freed too when nothing can rewrite them.
        let binders = bucket.paint_property_binders.get("fill").unwrap();
        assert!(!binders.depends_on_feature_state());
        let buffer = &binders.interleaved_vertex_buffer;
        let paint = paint_vertices(res, &geometry, buffer, false).expect("moved");
        assert!(paint.count() > 0);
        assert!(res.test_upload_vertices(&paint).is_some());
        assert!(!res.test_vertices_need_upload(&paint));
        assert!(buffer.shared_vertex_vector.data().is_empty());
    });
}

// The buckets of a tile's world copy are copies of the tile's, and the
// upload of either shares what the other moved into the context's stores,
// freeing its own data.
#[test]
fn world_copies_share_their_buckets_stored_geometry() {
    let mut bucket = data_driven_fill_bucket(&serde_json::json!(["to-color", ["get", "c"]]));
    let mut copy = bucket.clone();
    with_resources(|res| {
        let mut copy_geometry = BucketGeometry::default();
        upload(&mut copy, &mut copy_geometry, res);
        let mut geometry = BucketGeometry::default();
        bucket.upload(&mut Upload::geometry(&mut geometry, &[&copy_geometry], res));

        assert!(bucket.vertices.is_moved() && bucket.vertices.data().is_empty());
        assert!(bucket.triangles.is_moved() && bucket.triangles.data().is_empty());
        let vertices = bucket_vertices(&geometry, &bucket.vertices);
        assert!(vertices.is_some() && vertices == bucket_vertices(&copy_geometry, &copy.vertices));
        let indexes = bucket_indexes(&geometry, &bucket.triangles);
        assert!(indexes.is_some() && indexes == bucket_indexes(&copy_geometry, &copy.triangles));
        let mut paint = |bucket: &FillBucket, geometry: &BucketGeometry| {
            let buffer = &bucket.paint_property_binders.get("fill").unwrap().interleaved_vertex_buffer;
            paint_vertices(res, geometry, buffer, false)
        };
        assert_eq!(paint(&bucket, &geometry), paint(&copy, &copy_geometry));
    });
}

// gtest: Buckets.FillBucketKeepsPaintDataThatFeatureStateRewrites
#[test]
fn fill_bucket_keeps_paint_data_that_feature_state_rewrites() {
    let mut bucket = data_driven_fill_bucket(&serde_json::json!([
        "to-color",
        ["case", ["boolean", ["feature-state", "hover"], false], "red", "blue"]
    ]));

    with_resources(|res| {
        let mut geometry = BucketGeometry::default();
        upload(&mut bucket, &mut geometry, res);
        let binders = bucket.paint_property_binders.get("fill").unwrap();
        assert!(binders.depends_on_feature_state());
        let buffer = &binders.interleaved_vertex_buffer;
        let paint = paint_vertices(res, &geometry, buffer, binders.depends_on_feature_state()).expect("a copy");
        assert!(paint.count() > 0);
        assert!(res.test_upload_vertices(&paint).is_some());
        assert!(!buffer.shared_vertex_vector.is_moved());
        assert_eq!(buffer.shared_vertex_vector.data().len(), paint.count());
    });
}

// gtest: Buckets.LineBucket
#[test]
fn line_bucket() {
    let layout = LineLayoutProperties::PossiblyEvaluated::default();
    let mut bucket = empty_line_bucket(layout);
    assert!(!bucket.has_data());

    // Ignore invalid feature type.
    let point = collection(&[&[(0, 0)]]);
    bucket.add_feature(
        &feature(FeatureType::Point, &point),
        &point,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        0,
        &CanonicalTileID::new(0, 0, 0),
        &mut Tessellator::default(),
    );
    assert!(!bucket.has_data());

    let line = collection(&[&[(0, 0), (1, 1)]]);
    bucket.add_feature(
        &feature(FeatureType::LineString, &line),
        &line,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        1,
        &CanonicalTileID::new(0, 0, 0),
        &mut Tessellator::default(),
    );
    assert!(bucket.has_data());

    with_resources(|res| {
        upload(&mut bucket, &mut BucketGeometry::default(), res);
    });
}

// gtest: Buckets.LineBucketDrawablesBuildFromFreedIndexes
#[test]
fn line_bucket_drawables_build_from_freed_indexes() {
    let mut bucket = empty_line_bucket(LineLayoutProperties::PossiblyEvaluated::default());
    let line = collection(&[&[(0, 0), (100, 100), (200, 0)]]);
    bucket.add_feature(
        &feature(FeatureType::LineString, &line),
        &line,
        &ImagePositions::default(),
        &PatternLayerMap::default(),
        0,
        &CanonicalTileID::new(0, 0, 0),
        &mut Tessellator::default(),
    );
    assert!(bucket.has_data());

    with_resources(|res| {
        let mut geometry = BucketGeometry::default();
        let index_count = bucket.triangles.len();
        upload(&mut bucket, &mut geometry, res);

        // An earlier draw put the indexes in a buffer, which frees their CPU
        // copy.
        let triangles = bucket_indexes(&geometry, &bucket.triangles).expect("moved");
        let (_, kept, len) = res.test_upload_indexes(&triangles);
        assert!(!kept);

        // A layer that rebuilds its draws of the tile builds the segments
        // from the counts.
        let indexes = bucket_indexes(&geometry, &bucket.triangles).expect("moved");
        assert_eq!(res.test_upload_indexes(&indexes).2, index_count);
        assert_eq!(len, index_count);
    });
}

// FillBucket.TracksSDFPatternsPerLayer
// gtest: FillBucket.TracksSDFPatternsPerLayer
#[test]
fn tracks_sdf_patterns_per_layer() {
    let log = FixtureLog::new();
    let mut bucket = FillBucket::new(LayerBinders::default(), SubdivisionGranularitySetting::none());

    bucket.record_sdf_pattern("sdf-layer", true);
    bucket.record_sdf_pattern("rgba-layer", false);

    assert!(bucket.is_sdf_pattern("sdf-layer"));
    assert!(!bucket.is_sdf_pattern("rgba-layer"));
    assert!(!bucket.is_sdf_pattern("missing-layer"));
    assert!(log.is_empty());
}

// FillBucket.WarnsOnceForMixedPatternTypesPerBucket
// gtest: FillBucket.WarnsOnceForMixedPatternTypesPerBucket
#[test]
fn warns_once_for_mixed_pattern_types_per_bucket() {
    let log = FixtureLog::new();
    let mut first_bucket = FillBucket::new(LayerBinders::default(), SubdivisionGranularitySetting::none());
    let mut second_bucket = FillBucket::new(LayerBinders::default(), SubdivisionGranularitySetting::none());

    first_bucket.record_sdf_pattern("mixed-layer", true);
    first_bucket.record_sdf_pattern("mixed-layer", false);
    first_bucket.record_sdf_pattern("mixed-layer", false);
    second_bucket.record_sdf_pattern("mixed-layer", true);
    second_bucket.record_sdf_pattern("mixed-layer", false);

    assert_eq!(
        2,
        log.count(
            Level::WARN,
            crate::log_target::STYLE,
            "Cannot mix SDF and non-SDF fill patterns in a layer layer_id=mixed-layer"
        )
    );
}

/// The vertices of a line bucket for a line layer with `layout`, with one
/// feature per `(properties, line)`.
fn line_bucket_vertices(
    layout: &serde_json::Value,
    features: &[(serde_json::Value, &[(i16, i16)])],
) -> Vec<LineLayoutVertex> {
    let json = serde_json::json!({"type": "line", "id": "line", "source": "s", "layout": layout});
    let mut error = ConversionError::default();
    let layer = convert_layer(crate::registry().style(), &Convertible::from(&json), &mut error)
        .unwrap_or_else(|| panic!("{}", error.message));
    let layout = LayerStyle::<Line>::recover_ref(&**layer.style())
        .expect("line layer")
        .layout
        .evaluate(&PropertyEvaluationParameters::new(10.0));
    let mut bucket = empty_line_bucket(layout);
    for (index, (properties, line)) in features.iter().enumerate() {
        let line = collection(&[line]);
        let mut feature = feature(FeatureType::LineString, &line);
        for (key, value) in properties.as_object().expect("properties") {
            let value = match value {
                serde_json::Value::String(s) => Value::String(s.clone()),
                v => Value::Double(v.as_f64().expect("a string or number")),
            };
            feature.properties.insert(key.clone(), value);
        }
        bucket.add_feature(
            &feature,
            &line,
            &ImagePositions::default(),
            &PatternLayerMap::default(),
            index,
            &CanonicalTileID::new(0, 0, 0),
            &mut Tessellator::default(),
        );
    }
    bucket.vertices.data().into_owned()
}

#[test]
fn line_bucket_evaluates_cap_and_limits_per_feature() {
    // A sharp corner: its miter length is about 3.2, so a miter limit of 2
    // bevels it and 10 doesn't, and a round limit of 1 rounds it and 10 doesn't.
    const CORNER: &[(i16, i16)] = &[(0, 0), (100, 400), (200, 0)];
    for (property, values) in [
        ("line-cap", [serde_json::json!("butt"), serde_json::json!("round")]),
        ("line-miter-limit", [serde_json::json!(2), serde_json::json!(10)]),
        ("line-round-limit", [serde_json::json!(1), serde_json::json!(10)]),
    ] {
        let join = if property == "line-round-limit" { "round" } else { "miter" };
        let constant = |value: &serde_json::Value| {
            line_bucket_vertices(
                &serde_json::json!({"line-join": join, property: value}),
                &[(serde_json::json!({}), CORNER)],
            )
        };
        let first = constant(&values[0]);
        let second = constant(&values[1]);
        assert_ne!(first, second, "{property}: the two values make the same line");

        let data_driven = line_bucket_vertices(
            &serde_json::json!({"line-join": join, property: ["get", "v"]}),
            &[(serde_json::json!({"v": values[0]}), CORNER), (serde_json::json!({"v": values[1]}), CORNER)],
        );
        assert_eq!(data_driven, [first, second].concat(), "{property}");
    }
}

// A draw binds the buffer of the vertices it reads as a storage buffer as a
// buffer of its own, which its uploads write the vertices' updates to.
#[test]
fn a_draw_binds_the_vertices_it_reads_as_a_storage_buffer() {
    const ID: usize = crate::layers::fill_extrusion::programs::FILL_EXTRUSION_PULLED.buffer_id("wallVertices");
    use mln_engine::draw::{MeshDesc, Uniforms};
    use mln_gfx::{ColorMode, CullFaceMode, DrawMode};

    with_resources(|res| {
        let variant = mln_gfx::projection_variant::ProjectionVariant::Mercator;
        let shader = res.shader_key(
            &crate::layers::fill_extrusion::programs::FILL_EXTRUSION_PULLED,
            Uniforms::default(),
            variant,
        );
        let vertices = res.dynamic_vertices(&[[0u32; 2], [1; 2]]);
        let indexes = res.indexes(&[0, 2, 1, 1, 2, 3]);
        let mesh = res.mesh(MeshDesc {
            shader,
            color_mode: ColorMode::alpha_blended(),
            cull_face_mode: CullFaceMode::back_ccw(),
            mode: DrawMode::Triangles(),
            vertices: Vec::new(),
            vertex_count: 4,
            instances: None,
            indexes,
            ranges: vec![DrawRange::indexes(0)],
            textures: Default::default(),
        });
        mesh.read_as_storage(res, ID, Some(vertices.clone()));
        assert!(res.test_storage_buffer(&mesh, ID).is_none(), "bound before the upload");

        res.test_upload_mesh(&mesh);
        let buffer = res.test_upload_vertices(&vertices);
        assert!(buffer.is_some() && res.test_storage_buffer(&mesh, ID) == buffer);
        let uploaded = res.test_rendering_stats().buffer_updates;

        // An update goes to the same buffer.
        assert!(res.update_vertices(&vertices, &[[2u32; 2], [3; 2]]));
        res.test_upload_mesh(&mesh);
        assert_eq!(res.test_rendering_stats().buffer_updates, uploaded + 1);
        assert_eq!(res.test_storage_buffer(&mesh, ID), buffer);

        mesh.read_as_storage(res, ID, None);
        res.test_upload_mesh(&mesh);
        assert!(res.test_storage_buffer(&mesh, ID).is_none());
    });
}

// The pulled walls' shader finds a vertex's paint values where the paint
// attributes read them.
#[test]
fn the_paint_layout_of_pulled_walls_is_the_paint_attributes() {
    use mln_engine::draw::{VertexAttribute, VertexBinding};
    use mln_gfx::AttributeDataType::{Float, Float4};

    use crate::layers::fill_extrusion::layer::paint_layout;

    with_resources(|res| {
        assert_eq!(paint_layout(None), 0, "every property a uniform");

        // A vertex's base, its color's four floats, its height, then its
        // opacity.
        let paint = res.vertices(&[[0f32; 7]]);
        let attributes = [("base", Float, 0), ("color", Float4, 4), ("height", Float, 20), ("opacity", Float, 24)]
            .map(|(name, format, offset)| VertexAttribute { name, format, offset });
        // Seven words a vertex, six bits each: the base at 0, the height at
        // 5, the color at 1, the opacity at 6.
        let layout = 7 | 5 << 12 | 1 << 18 | 6 << 24;
        assert_eq!(paint_layout(Some(&VertexBinding::new(&paint, 28, attributes.to_vec()))), layout);
    });
}

// The pulled outlines' shader finds a vertex's paint values where the paint
// attributes read them.
#[test]
fn the_paint_layout_of_pulled_outlines_is_the_paint_attributes() {
    use mln_engine::draw::{VertexAttribute, VertexBinding};
    use mln_gfx::AttributeDataType::{Float, Float2, Float4};

    use crate::layers::fill::layer::outline_paint_layout;

    with_resources(|res| {
        assert_eq!(outline_paint_layout(None), 0, "every property a uniform");

        // A vertex's fill color, its opacity, then its outline color.
        let paint = res.vertices(&[[0f32; 5]]);
        let attributes = [("color", Float2, 0), ("opacity", Float, 8), ("outline_color", Float2, 12)]
            .map(|(name, format, offset)| VertexAttribute { name, format, offset });
        // Five words a vertex: the outline color at 3, the opacity at 2.
        assert_eq!(outline_paint_layout(Some(&VertexBinding::new(&paint, 20, attributes.to_vec()))), 0x0002_0305);

        // An interpolated outline color alone.
        let paint = res.vertices(&[[0f32; 4]]);
        let outline_color = vec![VertexAttribute { name: "outline_color", format: Float4, offset: 0 }];
        assert_eq!(outline_paint_layout(Some(&VertexBinding::new(&paint, 16, outline_color))), 4);
    });
}
