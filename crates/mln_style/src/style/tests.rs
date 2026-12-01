use std::time::Duration;

use approx::assert_ulps_eq;

use super::*;
use crate::bitmap::PremultipliedImage;
use crate::color::Color;
use crate::error::ErrorKind;
use crate::expression::Functions;
use crate::property::value::{PropertyValue, StyleValue as _};
use crate::size::Size;
use crate::source::SourceData;
use crate::sources::geojson::{GeoJSONOptions, GeoJsonSourceType, geojson_source};
use crate::sources::tileset::{VectorSourceType, vector_source as tileset_vector_source};
use crate::tests::util::{LogCapture, new_layer, parse_json};
use crate::tileset::{PartialTileset, Tileset};
use crate::types::{ProjectionDefinition, VisibilityType};

/// An empty style.
fn stub_style() -> Style {
    Style::new(StyleRegistry::with_builtins())
}

/// Makes `edit`, which must succeed.
fn edit(style: &mut Style, edit: Edit) {
    style.apply(edit).unwrap();
}

/// Sets the global state value `name`.
fn set_state(style: &mut Style, name: &str, value: Value) {
    edit(style, Edit::SetGlobalState { name: name.to_owned(), value });
}

/// Sets the property `name` of the layer `layer` to `value`.
fn set_layer_property(style: &mut Style, layer: &str, name: &str, value: serde_json::Value) -> Result<(), Error> {
    style.apply(Edit::SetLayerProperty { layer: layer.to_owned(), name: name.to_owned(), value })
}

/// A document's root members set the style's name, camera and transition;
/// each document replaces the last whole, and a member of the wrong type
/// takes its default.
#[test]
fn root_members_set_the_name_camera_and_transition() {
    let mut style = stub_style();
    style.load_json("{}");
    let defaults = style.default_camera();
    assert_eq!(
        StyleCamera {
            center: Some(LatLng::default()),
            center_altitude: Some(0.0),
            zoom: Some(0.0),
            bearing: Some(0.0),
            pitch: Some(0.0),
            roll: Some(0.0)
        },
        defaults
    );
    assert_eq!((Some(Duration::from_millis(300)), None), {
        let transition = style.transition_options();
        (transition.duration, transition.delay)
    });

    for (json, expected) in [
        (r#"{"center": [10, 20]}"#, StyleCamera { center: Some(LatLng::new(20.0, 10.0).unwrap()), ..defaults }),
        (r#"{"centerAltitude": 999}"#, StyleCamera { center_altitude: Some(999.0), ..defaults }),
        (r#"{"bearing": 24}"#, StyleCamera { bearing: Some(24.0), ..defaults }),
        (r#"{"zoom": 13.3}"#, StyleCamera { zoom: Some(13.3), ..defaults }),
        (r#"{"pitch": 60}"#, StyleCamera { pitch: Some(60.0), ..defaults }),
        (r#"{"roll": 99}"#, StyleCamera { roll: Some(99.0), ..defaults }),
        (r#"{"name": 23, "center": {}, "bearing": "north", "zoom": null, "pitch": "wide"}"#, defaults),
    ] {
        style.load_json(r#"{"name": "Test"}"#);
        assert_eq!("Test", style.name());
        style.load_json(json);
        assert_eq!(("", expected), (style.name(), style.default_camera()), "{json}");
    }

    style.load_json(r#"{"transition": { "duration": 500, "delay": 50 }}"#);
    let transition = style.transition_options();
    assert_eq!(
        (Some(Duration::from_millis(500)), Some(Duration::from_millis(50))),
        (transition.duration, transition.delay)
    );
}

#[test]
fn the_projection_loads_and_changes() {
    let mut style = stub_style();

    style.load_json(r#"{"projection": {"type": "globe"}}"#);
    assert_eq!(ProjectionDefinition::from_name("globe"), *style.projection().type_().as_constant().unwrap());

    style.load_json(r"{}");
    assert!(style.projection().type_().is_undefined());

    let mut projection = Projection::new();
    projection.set_type(PropertyValue::Constant(ProjectionDefinition::from_name("vertical-perspective")));
    edit(&mut style, Edit::SetProjection(projection));
    assert_eq!(
        ProjectionDefinition::from_name("vertical-perspective"),
        *style.projection().type_().as_constant().unwrap()
    );

    style.load_json(r#"{"projection": {"type": "EPSG:3413"}}"#);
    assert_eq!(Some("EPSG:3413"), style.projection().registered_name());
    assert!(style.projection().type_().is_undefined());

    // A name that is neither built in nor a registered projection's keeps the
    // default, with a warning.
    style.load_json(r#"{"projection": {"type": "orthographic"}}"#);
    assert!(style.projection().type_().is_undefined());
    assert_eq!(None, style.projection().registered_name());
}

fn make_image(id: &str) -> Arc<image::StyleImage> {
    Arc::new(
        image::StyleImage::new(
            id.to_owned(),
            PremultipliedImage::new(Size::new(16, 16)),
            2.0,
            false,
            Vec::new(),
            Vec::new(),
            None,
            None,
            None,
        )
        .unwrap(),
    )
}

/// Images come and go by ID; removing one the style lacks changes nothing.
#[test]
fn images_are_added_and_removed_by_id() {
    let mut style = stub_style();
    for id in ["one", "two", "three"] {
        edit(&mut style, Edit::AddImage(make_image(id)));
    }
    let before = style.clone();
    edit(&mut style, Edit::RemoveImage("one".to_owned()));
    assert_eq!(["images"], *parts_that_differ(&before, &style));
    edit(&mut style, Edit::RemoveImage("two".to_owned()));
    let before = style.clone();
    edit(&mut style, Edit::RemoveImage("two".to_owned()));
    assert!(before.is_same_version(&style));
    assert!(style.image("three").is_some());
    assert!(style.image("one").is_none() && style.image("two").is_none());
    assert_eq!(1, style.images().len());
}

/// "is-supported-script" of a literal folds, so a layout property that
/// branches on it is a constant the layer takes.
#[test]
fn is_supported_script_of_a_literal_folds_in_a_layout_property() {
    let mut style = stub_style();
    style.load_json(
        r#"{"version":8,"sources":{"s":{"type":"geojson","data":{"type":"FeatureCollection","features":[]}}},
        "layers":[{"id":"symbol","type":"symbol","source":"s",
        "layout":{"text-field":["case",["is-supported-script","မြန်မာ"],"local","fallback"]}}]}"#,
    );
    assert!(style.layer("symbol").is_some());
}

#[test]
fn transition_options_change_the_transition() {
    let mut style = stub_style();
    style.load_json(r#"{"version":8,"sources":{},"layers":[]}"#);
    let transition = |placement| {
        TransitionOptions::new(Some(Duration::from_millis(123)), Some(Duration::from_millis(45)), placement)
    };

    let before = style.clone();
    edit(&mut style, Edit::SetTransition(transition(true)));
    assert_eq!(Some(Duration::from_millis(123)), style.transition_options().duration);
    assert_eq!(Some(Duration::from_millis(45)), style.transition_options().delay);
    assert_eq!(["transition"], *parts_that_differ(&before, &style));

    let before = style.clone();
    edit(&mut style, Edit::SetTransition(transition(false)));
    assert!(!style.transition_options().enable_placement_transitions);
    assert_eq!(["transition"], *parts_that_differ(&before, &style));

    let before = style.clone();
    edit(&mut style, Edit::SetTransition(transition(false)));
    assert!(before.is_same_version(&style));
}

#[test]
fn a_layer_edit_that_changes_nothing_keeps_the_layers() {
    let mut style = stub_style();
    style.load_json(r#"{"version":8,"sources":{},"layers":[{"id":"bg","type":"background"}]}"#);

    let before = Arc::clone(style.layer_list());
    let same = style.layer("bg").unwrap().clone();
    edit(&mut style, Edit::SetLayer(same));
    assert!(Arc::ptr_eq(&before, style.layer_list()));

    set_layer_property(&mut style, "bg", "background-color", serde_json::json!("white")).unwrap();
    assert!(!Arc::ptr_eq(&before, style.layer_list()));

    let error = set_layer_property(&mut style, "absent", "background-color", serde_json::json!("white")).unwrap_err();
    assert_eq!(ErrorKind::NotFound, error.kind);
}

#[test]
fn layer_changes_leave_earlier_versions_unchanged() {
    let mut style = stub_style();
    style.load_json(
        r#"{"version":8,"sources":{},"layers":[{"id":"a","type":"background"},{"id":"b","type":"background"}]}"#,
    );
    let ids = |layers: &LayerList| layers.iter().map(|layer| layer.id().to_owned()).collect::<Vec<_>>();
    let loaded = style.clone();
    assert_eq!(["a", "b"], *ids(loaded.layer_list()));

    edit(&mut style, Edit::AddLayer { layer: new_layer("line", "c", "source"), before: Some("b".to_owned()) });
    let error = style
        .apply(Edit::AddLayer { layer: new_layer("line", "a", "source"), before: Some("b".to_owned()) })
        .unwrap_err();
    assert_eq!(ErrorKind::AlreadyExists, error.kind);
    assert_eq!("Layer a already exists", error.message);
    let added = style.clone();
    assert_eq!(["a", "c", "b"], *ids(added.layer_list()));
    assert_eq!(["layers"], *parts_that_differ(&loaded, &added));

    edit(&mut style, Edit::RemoveLayer("a".to_owned()));
    assert_eq!(["c", "b"], *ids(style.layer_list()));
    assert_eq!(["a", "b"], *ids(loaded.layer_list()));
    assert_eq!(["a", "c", "b"], *ids(added.layer_list()));
    let error = style.apply(Edit::RemoveLayer("a".to_owned())).unwrap_err();
    assert_eq!(ErrorKind::NotFound, error.kind);
}

#[test]
fn global_state_starts_at_the_defaults_and_null_resets_it() {
    let mut style = stub_style();

    // Defaults from the root "state" property are used as the initial global state.
    style.load_json(
        r#"{
        "version": 8,
        "state": {
            "showLabels": {"default": true},
            "categories": {"default": ["restaurant", "hotel"]},
            "noDefault": {}
        },
        "sources": {},
        "layers": []
    }"#,
    );

    let state = style.global_state();
    assert_eq!(2, state.len());
    assert_eq!(Value::Bool(true), state["showLabels"]);
    assert_eq!(
        Value::Array(vec![Value::String("restaurant".into()), Value::String("hotel".into())]),
        state["categories"]
    );
    assert!(!state.contains_key("noDefault"));

    // Setting a property updates the state.
    set_state(&mut style, "showLabels", Value::Bool(false));
    assert_eq!(Value::Bool(false), style.global_state()["showLabels"]);

    // Properties that are not defined in the style can also be set.
    set_state(&mut style, "custom", Value::Double(42.0));
    assert_eq!(Value::Double(42.0), style.global_state()["custom"]);

    // A null value resets the property to its default.
    set_state(&mut style, "showLabels", Value::Null);
    assert_eq!(Value::Bool(true), style.global_state()["showLabels"]);

    // A null value on a property without default resets to null.
    set_state(&mut style, "custom", Value::Null);
    assert_eq!(Value::Null, style.global_state()["custom"]);

    // Loading a new style resets the global state.
    style.load_json(r#"{"version": 8, "sources": {}, "layers": []}"#);
    assert!(style.global_state().is_empty());

    // Setting an absent property to null creates a null-valued entry, though
    // both evaluate to null in expressions.
    let before_null = Arc::clone(style.global_state());
    set_state(&mut style, "neverSet", Value::Null);
    assert!(!Arc::ptr_eq(&before_null, style.global_state()));
    let state = style.global_state();
    assert_eq!(1, state.len());
    assert_eq!(Value::Null, state["neverSet"]);

    // Repeating the same null assignment remains a no-op.
    let after_null = Arc::clone(style.global_state());
    set_state(&mut style, "neverSet", Value::Null);
    assert!(Arc::ptr_eq(&after_null, style.global_state()));
}

/// Setting a number equal to the one the state holds, of another arithmetic
/// type, changes nothing.
#[test]
fn an_equal_number_is_no_global_state_change() {
    let mut style = stub_style();
    style.load_json(r#"{"version": 8, "state": {"minSpeed": {"default": 50}}, "sources": {}, "layers": []}"#);
    let before = Arc::clone(style.global_state());
    set_state(&mut style, "minSpeed", Value::Double(50.0));
    assert!(Arc::ptr_eq(&before, style.global_state()));
    set_state(&mut style, "minSpeed", Value::Double(51.0));
    assert!(!Arc::ptr_eq(&before, style.global_state()));
}

#[test]
fn a_visibility_expression_follows_the_global_state() {
    let log = LogCapture::new();

    let mut style = stub_style();

    style.load_json(
        r#"{
        "version": 8,
        "state": {"showBackground": {"default": true}},
        "sources": {},
        "layers": [{
            "id": "background",
            "type": "background",
            "layout": {
                "visibility": ["case", ["to-boolean", ["global-state", "showBackground"]], "visible", "none"]
            }
        }]
    }"#,
    );

    assert!(style.layer("background").is_some());
    // Parsing the layer happens before it has access to the style's global
    // state, but a valid expression must not emit a spurious warning.
    assert!(log.is_empty(), "{:?}", log.messages());
    // The default from the root "state" property applies.
    assert_eq!(VisibilityType::Visible, style.layer("background").unwrap().visibility());

    set_state(&mut style, "showBackground", Value::Bool(false));
    assert_eq!(VisibilityType::None, style.layer("background").unwrap().visibility());

    set_state(&mut style, "showBackground", Value::Null);
    assert_eq!(VisibilityType::Visible, style.layer("background").unwrap().visibility());

    // Setting a constant visibility replaces the expression: further state
    // changes no longer apply.
    edit(&mut style, Edit::SetLayerVisibility { layer: "background".to_owned(), visibility: VisibilityType::None });
    set_state(&mut style, "showBackground", Value::Bool(true));
    assert_eq!(VisibilityType::None, style.layer("background").unwrap().visibility());
}

#[test]
fn a_visibility_expression_set_later_reads_the_current_state() {
    let log = LogCapture::new();

    let mut style = stub_style();

    style.load_json(
        r#"{
        "version": 8,
        "state": {"showBackground": {"default": false}},
        "sources": {},
        "layers": [{"id": "background", "type": "background"}]
    }"#,
    );

    assert_eq!(VisibilityType::Visible, style.layer("background").unwrap().visibility());

    // A visibility expression set after the style has loaded must be
    // evaluated against the current global state right away.
    let json = serde_json::json!(["case", ["to-boolean", ["global-state", "showBackground"]], "visible", "none"]);
    set_layer_property(&mut style, "background", "visibility", json).unwrap();
    assert_eq!(VisibilityType::None, style.layer("background").unwrap().visibility());

    // Runtime global state (not only style defaults) applies as well.
    set_state(&mut style, "showBackground", Value::Bool(true));
    assert_eq!(VisibilityType::Visible, style.layer("background").unwrap().visibility());

    let json = serde_json::json!(["case", ["to-boolean", ["global-state", "showBackground"]], "none", "visible"]);
    set_layer_property(&mut style, "background", "visibility", json).unwrap();
    assert_eq!(VisibilityType::None, style.layer("background").unwrap().visibility());
    assert!(log.is_empty(), "{:?}", log.messages());
}

#[test]
fn an_added_layer_reads_the_current_state() {
    let mut style = stub_style();
    style.load_json(r#"{"version": 8, "sources": {}, "layers": []}"#);
    set_state(&mut style, "showLayer", Value::Bool(false));

    let mut layer = new_layer("line", "line", "source");
    let json = parse_json(r#"["case", ["to-boolean", ["global-state", "showLayer"]], "visible", "none"]"#);
    assert!(layer.set_property("visibility", &Convertible::from(&json), None).is_none());
    assert_eq!(VisibilityType::Visible, layer.visibility());

    edit(&mut style, Edit::AddLayer { layer, before: None });
    assert_eq!(VisibilityType::None, style.layer("line").unwrap().visibility());
}

#[test]
fn a_visibility_expression_reads_only_the_global_state() {
    let mut style = stub_style();

    style.load_json(
        r#"{
        "version": 8,
        "sources": {},
        "layers": [{"id": "background", "type": "background"}]
    }"#,
    );

    // Visibility expressions may only depend on the global state.
    let json = serde_json::json!(["case", [">", ["zoom"], 10], "visible", "none"]);
    let error = set_layer_property(&mut style, "background", "visibility", json).unwrap_err();
    assert_eq!(ErrorKind::InvalidArgument, error.kind);
    assert_eq!(VisibilityType::Visible, style.layer("background").unwrap().visibility());
}

#[test]
fn the_sky_loads_and_is_replaced_whole() {
    let mut style = stub_style();

    assert!(style.sky().is_none());

    style.load_json(r#"{"sky":{}}"#);
    assert!(style.sky().expect("sky").properties.sky_color.value.is_undefined());

    style.load_json(r#"{"sky":{"sky-color":"blue","atmosphere-blend":0.4}}"#);
    let sky = style.sky().expect("sky");
    assert_eq!(Color::blue(), *sky.properties.sky_color.value.as_constant().unwrap());
    assert_ulps_eq!(0.4, *sky.properties.sky_atmosphere_blend.value.as_constant().unwrap());

    let mut replacement = Sky::new();
    assert!(
        replacement
            .set_property("fog-color", &Convertible::from(&serde_json::json!("red")), &Functions::with_builtins())
            .is_none()
    );
    edit(&mut style, Edit::SetSky(Some(replacement)));
    let sky = style.sky().expect("sky");
    assert!(sky.properties.sky_color.value.is_undefined());
    assert!(sky.properties.sky_atmosphere_blend.value.is_undefined());
    assert_eq!(Color::red(), *sky.properties.sky_fog_color.value.as_constant().unwrap());

    edit(&mut style, Edit::SetSky(None));
    assert!(style.sky().is_none());

    style.load_json(r#"{"sky":{"sky-color":"white"}}"#);
    assert!(style.sky().is_some());
    style.load_json(r"{}");
    assert!(style.sky().is_none());

    style.load_json(r#"{"sky":[]}"#);
    assert!(style.sky().is_none());
}

const TERRAIN_STYLE: &str = r#"{"version":8,"sources":{
    "dem":{"type":"raster-dem","tiles":["https://example.com/{z}/{x}/{y}.png"]},
    "points":{"type":"geojson","data":{"type":"FeatureCollection","features":[]}}},"layers":[]}"#;

/// `TERRAIN_STYLE` with the root `terrain` set to the JSON `terrain`.
fn terrain_style(terrain: &str) -> String {
    TERRAIN_STYLE.replace(r#""layers":[]"#, &format!(r#""layers":[],"terrain":{terrain}"#))
}

fn terrain_of(style: &Style) -> Option<(&str, f32)> {
    style.terrain().map(|terrain| (terrain.source.as_str(), terrain.exaggeration))
}

#[test]
fn the_terrain_is_parsed_set_replaced_and_cleared() {
    let mut style = stub_style();
    style.load_json(TERRAIN_STYLE);
    assert!(style.terrain().is_none());

    style.load_json(&terrain_style(r#"{"source":"dem","exaggeration":3}"#));
    assert_eq!(terrain_of(&style), Some(("dem", 3.0)));
    style.load_json(&terrain_style(r#"{"source":"dem"}"#));
    assert_eq!(terrain_of(&style), Some(("dem", 1.0)));
    style.load_json(TERRAIN_STYLE);

    edit(&mut style, Edit::SetTerrain(Some(Terrain::new("dem"))));
    assert_eq!(terrain_of(&style), Some(("dem", 1.0)));
    edit(&mut style, Edit::SetTerrain(Some(Terrain { source: "dem".to_owned(), exaggeration: 0.0 })));
    assert_eq!(terrain_of(&style), Some(("dem", 0.0)));
    edit(&mut style, Edit::SetTerrain(None));
    assert!(style.terrain().is_none());
}

#[test]
fn an_edit_that_sets_the_terrain_it_has_changes_nothing() {
    let mut style = stub_style();
    style.load_json(TERRAIN_STYLE);
    edit(&mut style, Edit::SetTerrain(Some(Terrain::new("dem"))));

    let before = style.clone();
    edit(&mut style, Edit::SetTerrain(Some(Terrain::new("dem"))));
    assert!(before.is_same_version(&style));

    edit(&mut style, Edit::SetTerrain(Some(Terrain { source: "dem".to_owned(), exaggeration: 2.0 })));
    assert!(!before.is_same_version(&style));
    assert_eq!(["terrain"], *parts_that_differ(&before, &style));

    edit(&mut style, Edit::SetTerrain(None));
    let before = style.clone();
    edit(&mut style, Edit::SetTerrain(None));
    assert!(before.is_same_version(&style));
}

#[test]
fn a_terrain_needs_a_raster_dem_source_if_the_style_has_the_source() {
    let mut style = stub_style();
    style.load_json(TERRAIN_STYLE);

    let before = style.clone();
    let error = style.apply(Edit::SetTerrain(Some(Terrain::new("points")))).unwrap_err();
    assert_eq!(ErrorKind::InvalidArgument, error.kind);
    assert!(before.is_same_version(&style));

    // A source the style lacks is accepted: the terrain waits for it.
    edit(&mut style, Edit::SetTerrain(Some(Terrain::new("absent"))));
    assert_eq!(terrain_of(&style), Some(("absent", 1.0)));
}

#[test]
fn a_terrains_exaggeration_is_finite_and_at_least_zero() {
    let mut style = stub_style();
    style.load_json(TERRAIN_STYLE);

    for exaggeration in [-1.0, f32::NAN, f32::INFINITY] {
        let terrain = Terrain { source: "dem".to_owned(), exaggeration };
        let error = style.apply(Edit::SetTerrain(Some(terrain))).unwrap_err();
        assert_eq!(ErrorKind::InvalidArgument, error.kind, "{exaggeration}");
    }
    assert!(style.terrain().is_none());

    // A number too large for an f32.
    style.load_json(&terrain_style(r#"{"source":"dem","exaggeration":1e40}"#));
    assert!(style.terrain().is_none());
}

#[test]
fn a_parsed_terrain_that_doesnt_fit_is_dropped() {
    let mut style = stub_style();

    let log = LogCapture::new();
    style.load_json(&terrain_style(r#"{"source":"points"}"#));
    assert!(style.terrain().is_none());
    assert!(log.messages().iter().any(|message| message.msg.contains("not a raster-dem source")));

    for terrain in [r#"{"source":"absent"}"#, r#"{"source":"dem","exaggeration":2}"#] {
        style.load_json(&terrain_style(terrain));
        assert!(style.terrain().is_some(), "{terrain}");
    }
    for (terrain, message) in [
        ("{}", "terrain must have a source"),
        (r#"{"source":1}"#, "terrain source must be a string"),
        (r#"{"source":"dem","exaggeration":"high"}"#, "terrain exaggeration must be a number"),
        (r#"{"source":"dem","exaggeration":-1}"#, "terrain exaggeration must be at least 0"),
        ("[]", "terrain must be an object"),
        ("null", "terrain must be an object"),
    ] {
        style.load_json(&terrain_style(terrain));
        assert!(style.terrain().is_none(), "{terrain}");
        assert!(log.messages().iter().any(|logged| logged.msg.contains(message)), "{terrain}");
    }
}

/// Only a layer keeps a source from being removed: the terrain stays, and
/// shows nothing until a source with its id is back.
#[test]
fn removing_the_terrains_source_keeps_the_terrain() {
    let mut style = stub_style();
    style.load_json(TERRAIN_STYLE);
    edit(&mut style, Edit::SetTerrain(Some(Terrain::new("dem"))));

    edit(&mut style, Edit::RemoveSource("dem".to_owned()));
    assert_eq!(terrain_of(&style), Some(("dem", 1.0)));
}

fn vector_source(id: &str) -> Source {
    tileset_vector_source(id, Some("mptiler://tiles/contours".to_owned()), PartialTileset::default())
}

#[test]
fn sources_keep_the_order_they_were_added_in() {
    let mut style = stub_style();
    for id in ["c", "b", "a"] {
        edit(&mut style, Edit::AddSource(vector_source(id)));
    }
    assert_eq!(["c", "b", "a"], *ids_of(style.sources()));
    let error = style.apply(Edit::AddSource(vector_source("b"))).unwrap_err();
    assert_eq!(ErrorKind::AlreadyExists, error.kind);

    // A changed source keeps its place.
    let before = style.clone();
    let mut common = *style.source("b").unwrap().common();
    common.volatile = true;
    edit(&mut style, Edit::SetSourceCommon { id: "b".to_owned(), common });
    assert_eq!(["c", "b", "a"], *ids_of(style.sources()));
    assert!(style.source("b").unwrap().common().volatile);
    assert_eq!(["sources"], *parts_that_differ(&before, &style));
    // The same members change nothing.
    let after = style.clone();
    edit(&mut style, Edit::SetSourceCommon { id: "b".to_owned(), common });
    assert!(after.is_same_version(&style));

    edit(&mut style, Edit::RemoveSource("b".to_owned()));
    assert_eq!(["c", "a"], *ids_of(style.sources()));
    assert_eq!(["c", "b", "a"], *ids_of(before.sources()));
    let error = style.apply(Edit::RemoveSource("b".to_owned())).unwrap_err();
    assert_eq!(ErrorKind::NotFound, error.kind);
}

/// A style with the raster DEM source `dem`, the GeoJSON source `points`,
/// and the circle layer `dots` on `points`.
const DOTS_STYLE: &str = r#"{"version":8,"sources":{
    "dem":{"type":"raster-dem","tiles":["https://example.com/{z}/{x}/{y}.png"]},
    "points":{"type":"geojson","data":{"type":"FeatureCollection","features":[]}}},
    "layers":[{"id":"dots","type":"circle","source":"points"}]}"#;

#[track_caller]
fn assert_incompatible(style: &mut Style, edit: Edit) {
    let before = style.clone();
    let error = style.apply(edit).unwrap_err();
    assert_eq!(ErrorKind::InvalidArgument, error.kind, "{error}");
    assert!(error.to_string().contains("not compatible"), "{error}");
    assert!(before.is_same_version(style));
}

#[test]
fn an_added_or_replaced_layer_needs_a_source_it_can_draw() {
    let mut style = stub_style();
    style.load_json(DOTS_STYLE);
    assert_incompatible(&mut style, Edit::AddLayer { layer: new_layer("circle", "more", "dem"), before: None });
    edit(&mut style, Edit::AddLayer { layer: new_layer("hillshade", "more", "dem"), before: None });
    assert_incompatible(&mut style, Edit::SetLayer(new_layer("circle", "dots", "dem")));
    edit(&mut style, Edit::SetLayer(new_layer("hillshade", "dots", "dem")));
}

#[test]
fn a_layers_source_property_needs_a_source_it_can_draw() {
    let mut style = stub_style();
    style.load_json(DOTS_STYLE);
    let source = |id: &str| Edit::SetLayerProperty {
        layer: "dots".to_owned(),
        name: "source".to_owned(),
        value: serde_json::json!(id),
    };
    assert_incompatible(&mut style, source("dem"));
    edit(&mut style, source("absent"));
}

#[test]
fn an_added_source_needs_to_feed_the_layers_that_name_it() {
    let mut style = stub_style();
    style.load_json(DOTS_STYLE);
    edit(&mut style, Edit::AddLayer { layer: new_layer("fill", "waiting", "s"), before: None });
    let raster = || crate::sources::tileset::raster_source("s", None, PartialTileset::default(), 256);
    assert_incompatible(&mut style, Edit::AddSource(raster()));
    edit(&mut style, Edit::RemoveLayer("waiting".to_owned()));
    edit(&mut style, Edit::AddSource(raster()));
}

#[test]
fn an_edit_replaces_only_the_part_it_changes() {
    let mut style = stub_style();
    style.load_json(r#"{"version":8,"sources":{},"layers":[{"id":"bg","type":"background"}]}"#);
    let mut case = |edit_to_make: Edit, parts: &[&str]| {
        let before = style.clone();
        edit(&mut style, edit_to_make);
        assert_eq!(parts, parts_that_differ(&before, &style));
    };
    case(Edit::SetLayerZoomRange { layer: "bg".to_owned(), min: 1.0, max: 2.0 }, &["layers"]);
    case(Edit::AddSource(vector_source("s")), &["sources"]);
    case(Edit::AddImage(make_image("i")), &["images"]);
    case(Edit::SetLight(Light::new()), &["light"]);
    case(Edit::SetSky(Some(Sky::new())), &["sky"]);
    case(Edit::SetTerrain(Some(Terrain::new("absent"))), &["terrain"]);
    case(Edit::SetProjection(Projection::new()), &["projection"]);
    case(Edit::SetTransition(TransitionOptions::new(Some(Duration::from_millis(1)), None, true)), &["transition"]);
    case(Edit::SetGlobalState { name: "k".to_owned(), value: Value::Bool(true) }, &["global state"]);
    case(Edit::SetGlobalStateDefaults(GlobalStateMap::new()), &["global state", "global state defaults"]);
    let other = Style::from_json(style.registry(), r#"{"version":8,"name":"other","sources":{},"layers":[]}"#).unwrap();
    assert!(!style.is_same_version(&other));
    assert!(style.is_same_version(&style.clone()));
}

/// The parts of `a` and `b` whose `Arc`s differ, and the transition if it
/// differs.
fn parts_that_differ(a: &Style, b: &Style) -> Vec<&'static str> {
    let sky = |style: &Style| style.sky().map(Arc::as_ptr);
    let terrain = |style: &Style| style.terrain().map(Arc::as_ptr);
    [
        ("layers", Arc::ptr_eq(a.layer_list(), b.layer_list())),
        ("sources", Arc::ptr_eq(a.sources(), b.sources())),
        ("images", Arc::ptr_eq(a.images(), b.images())),
        ("light", Arc::ptr_eq(a.light(), b.light())),
        ("sky", sky(a) == sky(b)),
        ("terrain", terrain(a) == terrain(b)),
        ("projection", Arc::ptr_eq(a.projection(), b.projection())),
        ("transition", a.transition_options() == b.transition_options()),
        ("global state", Arc::ptr_eq(a.global_state(), b.global_state())),
        ("global state defaults", Arc::ptr_eq(a.global_state_defaults(), b.global_state_defaults())),
    ]
    .into_iter()
    .filter_map(|(part, same)| (!same).then_some(part))
    .collect()
}

fn ids_of(sources: &SourceList) -> Vec<String> {
    sources.iter().map(|source| source.id().to_owned()).collect()
}

/// The style holds a source's description as its loader gives it, whatever
/// its type, unless the source has moved on to another load since.
#[test]
fn a_description_reaches_the_load_it_belongs_to() {
    let mut style = stub_style();
    let source = tileset_vector_source("tiles", Some("url".to_owned()), PartialTileset::default());
    edit(&mut style, Edit::AddSource(source.clone()));
    let describe =
        |id: &str, source: &Source, description: Arc<dyn std::any::Any + Send + Sync>| Edit::SetSourceDescription {
            id: id.to_owned(),
            instance: source.instance(),
            load: 0,
            description: Some(description),
        };
    edit(&mut style, describe("tiles", &source, Arc::new(7_u32)));
    let data = SourceData::<VectorSourceType>::recover(style.source("tiles").unwrap()).unwrap();
    assert_eq!(Some(&7), data.description::<u32>());
    assert_eq!(None, data.description::<Tileset>(), "a description of another type");

    let geojson = geojson_source("geojson", GeoJSONOptions::default_options());
    edit(&mut style, Edit::AddSource(geojson.clone()));
    edit(&mut style, GeoJsonSourceType::set_url("geojson", "url"));
    let before = style.clone();
    edit(&mut style, describe("geojson", &geojson, Arc::new(())));
    assert!(before.is_same_version(&style));
}
