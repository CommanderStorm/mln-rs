//! How the source types' sources load: what they describe their fetched
//! data and the style's GeoJSON as, and what they report. `mln_runtime`'s
//! integration tests cover how their tiles load.

use std::sync::Arc;

use mln_engine::source::{Described, Fetch, Load, SourceType};
use mln_style::conversion::{Convertible, Error};
use mln_style::feature::{Feature, Identifier, PropertyMap, Value};
use mln_style::source::{SourceData, convert_source};
use mln_style::sources::geojson::{GeoJSONOptions, GeoJsonSourceType};
use mln_style::sources::tileset::{TilesetSourceType, VectorKind, vector_source};
use mln_style::tileset::PartialTileset;
use mln_style::{Edit, Source, Style};

use crate::registry;
use crate::sources::geojson::{GeoJSONData, create_geojson_data, geojson_data, set_data};
use crate::sources::{GeoJsonSource, VectorSource};

/// What the source type `T` describes `data` as, for a source of `options`
/// on a Mercator map: a fetched resource, or `None` for what it makes of the
/// options alone.
fn describe<T: SourceType>(
    options: &mln_engine::source::OptionsOf<T>,
    data: Option<&[u8]>,
) -> Described<T::Description> {
    let (sender, receiver) = std::sync::mpsc::channel();
    T::describe(
        options,
        &mln_style::crs::WorldMapping::default(),
        data.map(|data| Arc::new(data.to_vec())),
        Box::new(move |described| {
            let _ = sender.send(described);
        }),
    );
    receiver.recv().expect("an answer")
}

/// The options of `source`, a GeoJSON source.
fn geojson_options(source: &Source) -> &mln_style::sources::geojson::GeoJsonSourceOptions {
    &SourceData::<GeoJsonSourceType>::recover(source).expect("a GeoJSON source").options
}

/// `source`, a GeoJSON source, with the description `data` gives it.
fn described_geojson(source: &Source, data: Option<&[u8]>) -> Source {
    let description = describe::<GeoJsonSource>(geojson_options(source), data).unwrap_or_else(|e| panic!("{e}"));
    source.with_description(description.map(|data| -> mln_style::source::ErasedDescription { Arc::new(data) }))
}

fn style_with(source: Source) -> Style {
    let mut style = Style::new(Arc::clone(registry().style()));
    style.apply(Edit::AddSource(source)).unwrap();
    style
}

/// The source the style JSON `json` converts to.
fn converted_source(json: &str) -> Result<Source, String> {
    let value: serde_json::Value = serde_json::from_str(json).expect("JSON");
    let mut error = Error::default();
    convert_source(&Convertible::from(&value), &mut error, "source", registry().style()).ok_or(error.message)
}

// A vector source with a URL fetches its TileJSON, and a TileJSON that
// isn't JSON fails it with the parser's message.
#[test]
fn a_corrupt_tilejson_fails_the_vector_source() {
    let source = vector_source("source", Some("url".to_owned()), PartialTileset::default());
    let data = SourceData::<TilesetSourceType<VectorKind>>::recover(&source).unwrap();
    let Load::Fetch(fetch) = VectorSource::load(data) else { panic!("a TileJSON to fetch") };
    assert_eq!(Fetch::Source("url".to_owned()), fetch);
    let error = describe::<VectorSource>(&data.options, Some(b"CORRUPTED")).expect_err("an error");
    assert_eq!("expected value at line 1 column 1", error.to_string());
}

// A vector source's TileJSON gives it its tileset, which changes its metadata.
#[test]
fn a_tilejson_describes_a_vector_source() {
    let source = vector_source("source", Some("url".to_owned()), PartialTileset::default());
    let data = SourceData::<TilesetSourceType<VectorKind>>::recover(&source).unwrap();
    let tileset = describe::<VectorSource>(&data.options, Some(br#"{"tiles": ["tiles"], "attribution": "a"}"#))
        .unwrap()
        .expect("a tileset");
    assert_eq!(vec!["tiles".to_owned()], tileset.tiles);
    assert!(VectorSource::metadata_changed(None, Some(&tileset)));
    assert!(!VectorSource::metadata_changed(Some(&tileset), Some(&tileset.clone())));

    let source = source.with_description(Some(Arc::new(tileset)));
    assert_eq!(Some("a".to_owned()), registry().source_attribution(&source));
}

// An inline tileset is the source's description, known without a fetch.
#[test]
fn an_inline_tileset_is_ready() {
    let source = converted_source(r#"{"type": "vector", "tiles": ["tiles"], "sparse": true}"#).unwrap();
    let data = SourceData::<TilesetSourceType<VectorKind>>::recover(&source).unwrap();
    let Load::Ready(tileset) = VectorSource::load(data) else { panic!("an inline tileset") };
    assert!(tileset.sparse);
    assert_eq!(vec!["tiles".to_owned()], tileset.tiles);
}

// The style's attribution stays through data the API sets and data fetched
// from a URL.
#[test]
fn a_geojson_source_keeps_the_styles_attribution() {
    let source = converted_source(
        r#"{"type": "geojson", "attribution": "Fixture data", "data": {"type": "FeatureCollection", "features": []}}"#,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(Some("Fixture data".to_owned()), registry().source_attribution(&source));

    let mut style = style_with(source);
    let data = create_geojson_data(r#"{"type": "Point", "coordinates": [1.1, 1.1]}"#.parse().unwrap(), &{
        GeoJSONOptions::default_options()
    });
    style.apply(set_data("source", Some(data.unwrap()))).unwrap();
    assert_eq!(Some("Fixture data".to_owned()), registry().source_attribution(style.source("source").unwrap()));

    style.apply(GeoJsonSourceType::set_url("source", "url")).unwrap();
    let source =
        described_geojson(style.source("source").unwrap(), Some(br#"{"type": "Point", "coordinates": [2.2, 2.2]}"#));
    assert!(geojson_data(&source).is_some());
    assert_eq!(Some("Fixture data".to_owned()), registry().source_attribution(&source));
}

// The style's GeoJSON is indexed as the source loads, from its options
// alone.
#[test]
fn inline_geojson_describes_its_source() {
    let source = converted_source(r#"{"type": "geojson", "data": {"type": "Point", "coordinates": [1, 2]}}"#).unwrap();
    let data = SourceData::<GeoJsonSourceType>::recover(&source).unwrap();
    assert!(matches!(GeoJsonSource::load(data), Load::Describe));
    let source = described_geojson(&source, None);
    let features =
        geojson_data(&source).expect("the GeoJSON's data").tile(&mln_style::tile_id::CanonicalTileID::new(0, 0, 0));
    assert_eq!(1, features.len());
}

// GeoJSON, fetched or in the style, that doesn't parse, convert or index
// fails the source, which loads empty, rather than the style.
#[test]
fn geojson_that_does_not_parse_or_index_describes_no_data() {
    let fetched: &[u8] = b"not json";
    for (json, fetched) in [
        (r#"{"type": "geojson", "data": "url"}"#, Some(fetched)),
        (r#"{"type": "geojson", "data": {"type": "Nothing"}}"#, None),
        (
            r#"{"type": "geojson", "cluster": true, "data": {"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}}]}}"#,
            None,
        ),
    ] {
        let source = converted_source(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        let style = style_with(source);
        let source = style.source("source").unwrap();
        assert!(matches!(describe::<GeoJsonSource>(geojson_options(source), fetched), Ok(None)), "{json}");
    }
}

// Data that the API gives replaces the style's GeoJSON, which no longer
// loads.
#[test]
fn set_data_replaces_inline_geojson() {
    let source = converted_source(r#"{"type": "geojson", "data": {"type": "Point", "coordinates": [1, 2]}}"#).unwrap();
    let mut style = style_with(source);
    let data: Arc<dyn GeoJSONData> = create_geojson_data(
        r#"{"type": "Point", "coordinates": [3, 4]}"#.parse().unwrap(),
        &GeoJSONOptions::default_options(),
    )
    .unwrap();
    style.apply(set_data("source", Some(Arc::clone(&data)))).unwrap();
    let source = style.source("source").unwrap();
    let options = geojson_options(source);
    assert!(options.inline.is_none() && options.url.is_none());
    assert!(matches!(GeoJsonSource::load(SourceData::<GeoJsonSourceType>::recover(source).unwrap()), Load::Done));
    assert!(Arc::ptr_eq(&data, geojson_data(source).unwrap()));
}

/// The ids of the features of `geojson`'s tile 0/0/0, built with `options`.
fn tile_ids(geojson: &str, options: GeoJSONOptions) -> Vec<Identifier> {
    let data = create_geojson_data(geojson.parse().unwrap(), &Arc::new(options)).unwrap();
    let mut ids: Vec<_> = data
        .tile(&mln_style::tile_id::CanonicalTileID::new(0, 0, 0))
        .iter()
        .map(|feature| feature.id.clone())
        .collect();
    ids.sort_by_key(|id| format!("{id:?}"));
    ids
}

// `generateId` numbers the features in order, in place of their ids, and
// `promoteId` gives them the values of its property instead.
#[test]
fn geojson_features_take_generated_or_promoted_ids() {
    let point = |id: &str, foo: &str| {
        format!(
            r#"{{"type": "Feature", "id": {id}, "properties": {{"foo": {foo}}}, "geometry": {{"type": "Point", "coordinates": [0, 0]}}}}"#
        )
    };
    let features = [point("7", r#""a""#), point(r#""x""#, "true"), point("9", "1.5"), point("10", "{}")];
    let geojson = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    let options = GeoJSONOptions::default;
    assert_eq!(
        [Identifier::Uint(0), Identifier::Uint(1), Identifier::Uint(2), Identifier::Uint(3)],
        *tile_ids(&geojson, GeoJSONOptions { generate_id: true, ..options() })
    );
    let promote_id = Some("foo".to_owned());
    for generate_id in [false, true] {
        assert_eq!(
            [Identifier::Double(1.5), Identifier::Null, Identifier::String("a".to_owned()), Identifier::Uint(1)],
            *tile_ids(&geojson, GeoJSONOptions { generate_id, promote_id: promote_id.clone(), ..options() }),
            "promoteId wins over generateId: {generate_id}"
        );
    }
}

// A clustered source's clusters don't take the ids that `generateId` gives
// its points: here the cluster of points 0 and 1 at zoom 1 has the
// `cluster_id` 2, the id of point 2. Points with promoted ids leave the
// clusters their own.
#[test]
fn generated_ids_leave_clusters_ids_of_their_own() {
    let point = |lng: f64| {
        format!(
            r#"{{"type": "Feature", "properties": {{}}, "geometry": {{"type": "Point", "coordinates": [{lng}, 10]}}}}"#
        )
    };
    let geojson =
        format!(r#"{{"type": "FeatureCollection", "features": [{}, {}, {}]}}"#, point(10.0), point(10.01), point(80.0));
    let tile = |promote_id: Option<&str>| {
        let options = GeoJSONOptions {
            cluster: true,
            cluster_max_zoom: 1,
            generate_id: true,
            promote_id: promote_id.map(str::to_owned),
            ..GeoJSONOptions::default()
        };
        let data = create_geojson_data(geojson.parse().unwrap(), &Arc::new(options)).unwrap();
        data.tile(&mln_style::tile_id::CanonicalTileID::new(1, 1, 0))
    };
    let cluster_id = |features: &[Feature<i16, Arc<PropertyMap>>]| {
        let cluster = features.iter().find(|feature| feature.properties.contains_key("cluster")).expect("a cluster");
        (cluster.properties.get("cluster_id").cloned(), cluster.id.clone())
    };
    let generated = tile(None);
    assert_eq!((Some(Value::Uint(2)), Identifier::Uint(5)), cluster_id(&generated));
    let point = generated.iter().find(|feature| !feature.properties.contains_key("cluster")).expect("a point");
    assert_eq!(Identifier::Uint(2), point.id);
    assert_eq!((Some(Value::Uint(2)), Identifier::Uint(2)), cluster_id(&tile(Some("name"))));
}

// A source's filter drops the features that fail it, at zoom 0, before
// `generateId` numbers the rest; a lone feature, too.
#[test]
fn geojson_filter_drops_features_before_they_take_ids() {
    let source = converted_source(
        r#"{"type": "geojson", "data": "url", "generateId": true, "filter": [">", ["get", "n"], ["zoom"]]}"#,
    )
    .unwrap();
    let options = || (*geojson_options(&source).options).clone();
    let point = |n: u32| {
        format!(
            r#"{{"type": "Feature", "properties": {{"n": {n}}}, "geometry": {{"type": "Point", "coordinates": [0, 0]}}}}"#
        )
    };
    let features = [point(0), point(1), point(0), point(2)];
    let geojson = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    assert_eq!([Identifier::Uint(0), Identifier::Uint(1)], *tile_ids(&geojson, options()));
    assert_eq!(Vec::<Identifier>::new(), tile_ids(&point(0), options()));
    assert_eq!([Identifier::Uint(0)], *tile_ids(&point(1), options()));
}
