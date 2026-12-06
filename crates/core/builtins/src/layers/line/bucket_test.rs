use mln_engine::layer::binders::LayerBinders;
use mln_engine::layer::{Bucket as _, BucketGeometry, Upload, bucket_indexes};
use mln_engine::tile::OverscaledTileID;
use mln_style::crs::WorldMapping;
use mln_style::geometry::FeatureType;
use mln_style::layers::line_layer_properties::LineLayoutProperties;
use mln_style::property::stage::PossiblyEvaluated;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;

use super::LineBucket;
use crate::layers::tessellator::Tessellator;
use crate::layers::test_support::{TestFeature, collection, with_resources};

/// A line bucket of a tile at zoom 10 with each line of `features`.
fn line_bucket(features: &[(FeatureType, &[(i16, i16)])]) -> LineBucket {
    let tile = OverscaledTileID::new(10, 0, CanonicalTileID::new(10, 0, 0));
    let layout = LineLayoutProperties::<PossiblyEvaluated>::default();
    let mut bucket = LineBucket::new(layout, LayerBinders::default(), tile, SubdivisionGranularitySetting::none());
    for &(kind, line) in features {
        let geometry = collection(&[line]);
        let feature = TestFeature::new(kind, &geometry);
        let canonical = CanonicalTileID::new(0, 0, 0);
        bucket.add_geometry(&geometry, &feature, &canonical, &WorldMapping::default(), &mut Tessellator::default());
    }
    bucket
}

#[test]
fn a_line_bucket_skips_lines_too_short_to_draw() {
    for (kind, line) in [
        (FeatureType::Point, &[(0, 0)][..]),
        (FeatureType::LineString, &[(0, 0)]),
        (FeatureType::Polygon, &[(0, 0), (1, 1)]),
    ] {
        assert!(!line_bucket(&[(kind, line)]).has_data(), "{kind:?} {line:?}");
    }
    assert!(line_bucket(&[(FeatureType::LineString, &[(0, 0), (1, 1)])]).has_data());
}

#[test]
fn line_draws_build_from_the_counts_of_freed_indexes() {
    let mut bucket = line_bucket(&[(FeatureType::LineString, &[(0, 0), (100, 100), (200, 0)])]);
    let index_count = bucket.triangles.len();
    with_resources(|res| {
        let mut geometry = BucketGeometry::default();
        bucket.upload(&mut Upload::geometry(&mut geometry, &[], res));

        // An earlier draw put the indexes in a buffer, which frees their CPU
        // copy.
        let triangles = bucket_indexes(&geometry, &bucket.triangles).expect("moved");
        let (_, kept, len) = res.test_upload_indexes(&triangles);
        assert!(!kept);
        assert_eq!(len, index_count);

        // A layer that rebuilds its draws of the tile builds the segments
        // from the counts.
        let indexes = bucket_indexes(&geometry, &bucket.triangles).expect("moved");
        assert_eq!(res.test_upload_indexes(&indexes).2, index_count);
    });
}
