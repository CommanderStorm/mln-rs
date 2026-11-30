use super::*;
use crate::bitmap::PremultipliedImage;
use crate::conversion::Convertible;
use crate::layer::Layer;
use crate::size::Size;
use crate::sources::geojson::{GeoJSONOptions, geojson_source};
use crate::sources::tileset::vector_source;
use crate::tests::util::{new_layer, parse_json};
use crate::tileset::PartialTileset;
use crate::{Edit, StyleRegistry};

fn list(layers: &[&Layer]) -> Arc<LayerList> {
    let mut list = LayerList::default();
    list.extend(layers.iter().map(|layer| (*layer).clone()));
    Arc::new(list)
}

fn changes(old: &[&Layer], new: &[&Layer]) -> (Vec<(String, LayerChange)>, bool) {
    let changes = LayerChanges::between(&list(old), &list(new));
    (changes.iter().map(|(id, change)| (id.to_string(), change)).collect(), changes.order_changed)
}

fn changed(mut layer: Layer, name: &str, json: &str) -> Layer {
    let value = parse_json(json);
    assert!(layer.set_property(name, &Convertible::from(&value), None).is_none(), "{name}");
    layer
}

/// Layers differ by id, type and style. The order changes when layers move,
/// come or go, and a list that only moves its layers changes nothing else.
#[test]
fn layer_changes_name_each_layer_and_how_it_changed() {
    let (a, b) = (new_layer("line", "a", "s"), new_layer("line", "b", "s"));
    let a_again = new_layer("line", "a", "s");
    let a_fill = new_layer("fill", "a", "s");
    let a_wider = changed(a.clone(), "line-width", r#"["get", "width"]"#);
    let a_red = changed(a.clone(), "line-color", r##""#ff0000""##);
    let change = |id: &str, change| vec![(id.to_owned(), change)];
    for (name, old, new, expected) in [
        ("nothing", vec![], vec![], (vec![], false)),
        ("the same layers", vec![&a, &b], vec![&a, &b], (vec![], false)),
        ("an added layer", vec![&a], vec![&a, &b], (change("b", LayerChange::Added), true)),
        ("a removed layer", vec![&a, &b], vec![&a], (change("b", LayerChange::Removed), true)),
        ("a moved layer", vec![&a, &b], vec![&b, &a], (vec![], true)),
        // An equal layer made apart is restyled, as nothing compares styles.
        ("an equal layer", vec![&a], vec![&a_again], (change("a", LayerChange::Restyled), false)),
        ("a layer of another type", vec![&a], vec![&a_fill], (change("a", LayerChange::Replaced), true)),
        ("a restyled layer", vec![&a], vec![&a_red], (change("a", LayerChange::Restyled), false)),
        ("a relaid layer", vec![&a], vec![&a_wider], (change("a", LayerChange::Relaid), false)),
        ("a moved layer that changed", vec![&a, &b], vec![&b, &a_wider], (change("a", LayerChange::Relaid), true)),
    ] {
        assert_eq!(expected, changes(&old, &new), "{name}");
    }
    assert!(LayerChange::Relaid.relayouts() && !LayerChange::Restyled.relayouts());
}

/// Filters parsed apart are equal when their expressions are, so a layer
/// that keeps an equal filter is only restyled.
#[test]
fn an_equal_filter_parsed_again_is_no_change() {
    let filtered = || changed(new_layer("line", "l", "s"), "filter", r#"["==", ["get", "class"], "road"]"#);
    let old = filtered();
    let new = changed(filtered(), "line-color", r##""#ff0000""##);
    assert_eq!((vec![("l".to_owned(), LayerChange::Restyled)], false), changes(&[&old], &[&new]));
    let refiltered = changed(old.clone(), "filter", r#"["==", ["get", "class"], "road"]"#);
    assert!(Arc::ptr_eq(old.style(), refiltered.style()), "setting an equal filter changes nothing");
}

const STYLE: &str = r#"{"version":8,
    "sources":{"c":{"type":"geojson","data":{"type":"FeatureCollection","features":[]}},
               "a":{"type":"geojson","data":{"type":"FeatureCollection","features":[]}}},
    "layers":[{"id":"bg","type":"background"},{"id":"dots","type":"circle","source":"a"}]}"#;

fn style() -> Style {
    Style::from_json(&StyleRegistry::with_builtins(), STYLE).unwrap()
}

fn vector(id: &str) -> Source {
    vector_source(id, Some("mbtiles://tiles".to_owned()), PartialTileset::default())
}

fn image(id: &str) -> Arc<image::StyleImage> {
    let pixels = PremultipliedImage::new(Size::new(2, 2));
    Arc::new(
        image::StyleImage::new(id.to_owned(), pixels, 1.0, false, Vec::new(), Vec::new(), None, None, None).unwrap(),
    )
}

fn keys<V>(map: &VecMap<String, V>) -> Vec<&str> {
    map.keys().map(String::as_str).collect()
}

fn layer_changes(diff: &StyleDiff) -> Vec<(String, LayerChange)> {
    diff.layers.iter().map(|(id, change)| (id.to_string(), change)).collect()
}

#[test]
fn a_renderer_with_nothing_gets_everything_added() {
    let mut style = style();
    style.apply(Edit::AddImage(image("i"))).unwrap();
    let diff = StyleDiff::between(None, &style);
    assert_eq!([("bg".to_owned(), LayerChange::Added), ("dots".to_owned(), LayerChange::Added)], *layer_changes(&diff));
    assert!(diff.layers.order_changed);
    assert_eq!(["a", "c"], *keys(&diff.sources.added));
    assert_eq!(["i"], *keys(&diff.images.added));
    assert!(diff.sources.removed.is_empty() && diff.images.removed.is_empty());

    let diff = StyleDiff::between(Some(&style), &style.clone());
    assert!(diff.layers.is_empty() && diff.sources.is_empty() && diff.images.is_empty());
}

#[test]
fn sources_go_in_id_order() {
    let mut style = style();
    style.apply(Edit::AddSource(vector("b"))).unwrap();
    let sorted: Vec<_> = sources_by_id(style.sources()).iter().map(|source| source.id().to_owned()).collect();
    assert_eq!(["a", "b", "c"], *sorted);
}

#[test]
fn sources_differ_by_id_record_and_type() {
    let old = style();
    let mut new = old.clone();
    let geojson_a = geojson_source("a", GeoJSONOptions::default_options());
    for source in [vector("c"), geojson_a, vector("d")] {
        let _ = new.apply(Edit::RemoveSource(source.id().to_owned()));
        new.apply(Edit::AddSource(source)).unwrap();
    }
    let diff = StyleDiff::between(Some(&old), &new);
    assert_eq!(["c", "d"], *keys(&diff.sources.added));
    assert_eq!(["c"], *keys(&diff.sources.removed));
    assert_eq!(["a"], *keys(&diff.sources.changed));
}

#[test]
fn images_differ_by_id_and_value() {
    let mut old = style();
    for id in ["kept", "changed", "removed"] {
        old.apply(Edit::AddImage(image(id))).unwrap();
    }
    let mut new = old.clone();
    new.apply(Edit::AddImage(image("changed"))).unwrap();
    new.apply(Edit::RemoveImage("removed".to_owned())).unwrap();
    new.apply(Edit::AddImage(image("added"))).unwrap();
    let diff = StyleDiff::between(Some(&old), &new);
    assert_eq!(["added"], *keys(&diff.images.added));
    assert_eq!(["removed"], *keys(&diff.images.removed));
    assert_eq!(["changed"], *keys(&diff.images.changed));
}

/// A global state key that a layer's visibility reads relays the layer out.
#[test]
fn global_state_that_a_visibility_reads_relays_its_layer() {
    let mut stateful = style();
    let visibility = serde_json::json!(["case", ["to-boolean", ["global-state", "show"]], "visible", "none"]);
    stateful
        .apply(Edit::SetLayerProperty { layer: "dots".to_owned(), name: "visibility".to_owned(), value: visibility })
        .unwrap();
    let mut shown = stateful.clone();
    shown.apply(Edit::SetGlobalState { name: "show".to_owned(), value: crate::feature::Value::Bool(true) }).unwrap();
    let diff = StyleDiff::between(Some(&stateful), &shown);
    assert_eq!([("dots".to_owned(), LayerChange::Relaid)], *layer_changes(&diff));
}
