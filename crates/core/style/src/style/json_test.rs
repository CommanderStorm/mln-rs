//! The style's JSON-text entry points, which a map's API calls: what they read
//! back, and the error kind and message of each input they refuse.

use std::sync::Arc;

use crate::StyleRegistry;
use crate::error::{Error, ErrorKind};
use crate::style::Style;

const EMPTY_GEOJSON_SOURCE: &str = r#"{"type":"geojson","data":{"type":"FeatureCollection","features":[]}}"#;
const DEM_SOURCE: &str = r#"{"type":"raster-dem","tiles":["https://example.com/dem/{z}/{x}/{y}.png"],"tileSize":256}"#;
const DOTS: &str = r#"{"id":"dots","type":"circle","source":"points"}"#;

fn loaded_style() -> Style {
    let mut style = Style::new(StyleRegistry::with_builtins());
    style.load_json(r#"{"version":8,"sources":{},"layers":[]}"#);
    style
}

/// A loaded style with the GeoJSON source `points` and the circle layer
/// `dots` on it.
fn style_with_dots() -> Style {
    let mut style = loaded_style();
    style.add_source_json("points", EMPTY_GEOJSON_SOURCE);
    style.add_layer_json(DOTS, None).unwrap();
    style
}

#[track_caller]
fn assert_fails(result: Result<impl std::fmt::Debug, Error>, kind: ErrorKind, message: &str) {
    let error = result.expect_err("the call should fail");
    assert_eq!(error.kind, kind, "{}", error.message);
    assert!(error.message.contains(message), "{:?} doesn't contain {message:?}", error.message);
}

fn property(style: &Style, layer_id: &str, name: &str) -> Option<String> {
    style.layer_property_json(layer_id, name).unwrap()
}

fn set_property(style: &mut Style, layer_id: &str, name: &str, json: &str) {
    style.set_layer_property_json(layer_id, name, json).unwrap();
}

#[test]
fn missing_style_ids_report_not_found() {
    let mut style = loaded_style();
    assert_fails(
        style.set_layer_property_json("absent-layer", "circle-radius", "4"),
        ErrorKind::NotFound,
        r#"layer "absent-layer" does not exist"#,
    );
    assert_fails(
        style.layer_property_json("absent-layer", "circle-radius"),
        ErrorKind::NotFound,
        r#"layer "absent-layer" does not exist"#,
    );
    assert_fails(
        style.add_layer_json(r#"{"id":"paper","type":"background"}"#, Some("absent-layer")),
        ErrorKind::NotFound,
        r#"before_layer_id "absent-layer" does not exist"#,
    );
    assert_fails(
        style.add_layer_json(r#"{"id":"hillshade","type":"hillshade","source":"absent-source"}"#, None),
        ErrorKind::NotFound,
        r#"layer "hillshade" uses source "absent-source", which does not exist"#,
    );
    assert_eq!(style.layers().len(), 0);
    assert_eq!(style.layer_json("absent-layer"), None);
}

#[test]
fn layers_go_below_the_before_layer() {
    let mut style = style_with_dots();
    style.add_layer_json(r#"{"id":"paper","type":"background"}"#, Some("dots")).unwrap();
    style.add_layer_json(r#"{"id":"top","type":"background"}"#, None).unwrap();
    let ids: Vec<String> = style.layers().map(|layer| layer.id().to_owned()).collect();
    assert_eq!(ids, ["paper", "dots", "top"]);
}

#[test]
fn malformed_layers_are_invalid_arguments() {
    let mut style = style_with_dots();
    assert_fails(style.add_layer_json(r#"{"id":"#, None), ErrorKind::InvalidArgument, "style layer is not valid JSON");
    assert_fails(
        style.add_layer_json(r#"{"id":"odd","type":"no-such-layer-type"}"#, None),
        ErrorKind::InvalidArgument,
        "style layer: ",
    );
    assert_eq!(style.layers().len(), 1);
}

// A hillshade layer requires a raster DEM source, and a circle layer can't
// draw one. A layer ID is taken once.
#[test]
fn a_layer_requires_a_source_that_supports_its_type() {
    let mut style = loaded_style();
    style.add_source_json("dem", DEM_SOURCE);
    style.add_source_json("points", EMPTY_GEOJSON_SOURCE);

    let hillshade = r#"{"id":"hillshade","type":"hillshade","source":"dem"}"#;
    style.add_layer_json(hillshade, None).unwrap();
    let layer = style.layer("hillshade").unwrap();
    assert_eq!(layer.info().name, "hillshade");
    assert_eq!(layer.source_id(), "dem");
    assert_fails(
        style.add_layer_json(hillshade, None),
        ErrorKind::AlreadyExists,
        r#"layer "hillshade" already exists"#,
    );

    assert_fails(
        style.add_layer_json(r#"{"id":"on-points","type":"hillshade","source":"points"}"#, None),
        ErrorKind::InvalidArgument,
        r#"source "points" does not support hillshade layer "on-points""#,
    );
    assert_fails(
        style.add_layer_json(r#"{"id":"dots","type":"circle","source":"dem"}"#, None),
        ErrorKind::InvalidArgument,
        r#"source "dem" does not support circle layer "dots""#,
    );
    assert_eq!(style.layers().len(), 1);
}

// A bad property name or value on a live layer is an invalid argument that
// leaves the layer as it was.
#[test]
fn layer_properties_and_filters_round_trip_through_json() {
    let mut style = style_with_dots();

    assert_eq!(property(&style, "dots", "circle-radius"), None);
    set_property(&mut style, "dots", "circle-radius", "4");
    assert_eq!(property(&style, "dots", "circle-radius").as_deref(), Some("4.0"));
    set_property(&mut style, "dots", "circle-color", r##""#ff0000""##);
    assert_eq!(property(&style, "dots", "circle-color").as_deref(), Some(r#""rgba(255,0,0,1)""#));

    assert_fails(
        style.set_layer_property_json("dots", "fill-color", r##""#00ff00""##),
        ErrorKind::InvalidArgument,
        r#"property "fill-color" of layer "dots""#,
    );
    assert_fails(
        style.set_layer_property_json("dots", "circle-radius", r#"{"radius":"#),
        ErrorKind::InvalidArgument,
        r#"property "circle-radius" of layer "dots" is not valid JSON"#,
    );
    assert_fails(
        style.set_layer_property_json("dots", "circle-radius", r#""big""#),
        ErrorKind::InvalidArgument,
        r#"property "circle-radius" of layer "dots": "#,
    );
    assert_eq!(property(&style, "dots", "circle-radius").as_deref(), Some("4.0"));
    // A name the layer type lacks reads as unset rather than failing.
    assert_eq!(property(&style, "dots", "fill-color"), None);

    assert_eq!(property(&style, "dots", "filter"), None);
    let filter = r#"["==",["get","kind"],"park"]"#;
    set_property(&mut style, "dots", "filter", filter);
    assert_eq!(property(&style, "dots", "filter").as_deref(), Some(filter));
    set_property(&mut style, "dots", "filter", "null");
    assert_eq!(property(&style, "dots", "filter"), None);

    set_property(&mut style, "dots", "circle-radius", "null");
    assert_eq!(property(&style, "dots", "circle-radius"), None);
}

#[test]
fn root_properties_match_serialization_and_null_resets_zoom() {
    let mut style = style_with_dots();
    assert_eq!(property(&style, "dots", "source").as_deref(), Some("\"points\""));
    assert_eq!(property(&style, "dots", "source-layer"), None);

    for name in ["minzoom", "maxzoom"] {
        assert_eq!(property(&style, "dots", name), None);
        set_property(&mut style, "dots", name, "4.5");
        assert_eq!(property(&style, "dots", name).as_deref(), Some("4.5"));
        set_property(&mut style, "dots", name, "null");
        assert_eq!(property(&style, "dots", name), None);
    }
    let layer = style.layer("dots").unwrap();
    assert_eq!(layer.min_zoom(), f64::NEG_INFINITY);
    assert_eq!(layer.max_zoom(), f64::INFINITY);
    let json = style.layer_json("dots").unwrap();
    assert!(!json.contains("minzoom") && !json.contains("maxzoom"), "{json}");
}

// The layer's JSON is the whole layer as it stands after later edits, and adds
// back as the same layer.
#[test]
fn layer_json_serializes_the_current_layer() {
    let mut style = loaded_style();
    style
        .add_layer_json(r##"{"id":"paper","type":"background","paint":{"background-color":"#ff0000"}}"##, None)
        .unwrap();
    set_property(&mut style, "paper", "minzoom", "2.0");

    let json = style.layer_json("paper").unwrap();
    for part in
        [r#""id":"paper""#, r#""type":"background""#, r#""background-color":"rgba(255,0,0,1)""#, r#""minzoom":2.0"#]
    {
        assert!(json.contains(part), "{json} doesn't contain {part}");
    }

    style.apply(crate::Edit::RemoveLayer("paper".to_owned())).unwrap();
    style.add_layer_json(&json, None).unwrap();
    assert_eq!(style.layer_json("paper").unwrap(), json);
}

// A layer's source and source layer change only on layer types that take a
// source. The source need not exist yet, and an empty source layer clears it.
#[test]
fn source_bindings_change_only_on_layers_that_take_a_source() {
    let mut style = style_with_dots();
    style.add_layer_json(r#"{"id":"paper","type":"background"}"#, None).unwrap();

    set_property(&mut style, "dots", "source", r#""not-yet-added""#);
    assert_eq!(style.layer("dots").unwrap().source_id(), "not-yet-added");
    assert_eq!(property(&style, "dots", "source").as_deref(), Some("\"not-yet-added\""));
    set_property(&mut style, "dots", "source-layer", r#""pois""#);
    assert_eq!(property(&style, "dots", "source-layer").as_deref(), Some("\"pois\""));
    set_property(&mut style, "dots", "source-layer", r#""""#);
    assert_eq!(property(&style, "dots", "source-layer"), None);

    assert_fails(
        style.set_layer_property_json("paper", "source", r#""points""#),
        ErrorKind::InvalidArgument,
        r#"background layer "paper" does not take a source"#,
    );
    assert_fails(
        style.set_layer_property_json("paper", "source-layer", r#""pois""#),
        ErrorKind::InvalidArgument,
        r#"background layer "paper" does not take a source-layer"#,
    );
    assert_eq!(property(&style, "paper", "source"), None);
    assert_eq!(property(&style, "paper", "source-layer"), None);
}

// A layer's visibility reads back as the layer's JSON writes it: "visible"
// is the default and reads back as no value.
#[test]
fn layer_visibility_round_trips_through_json() {
    let mut style = style_with_dots();
    assert_eq!(property(&style, "dots", "visibility"), None);
    for (json, expected) in [
        (r#""none""#, Some(r#""none""#)),
        (r#""visible""#, None),
        (r#"["global-state","shown"]"#, Some(r#"["string",["global-state","shown"]]"#)),
        ("null", None),
    ] {
        set_property(&mut style, "dots", "visibility", json);
        assert_eq!(property(&style, "dots", "visibility").as_deref(), expected, "after setting {json}");
    }
}

#[test]
fn the_style_light_round_trips_through_json() {
    let mut style = loaded_style();
    let light = r#"{"anchor":"viewport","intensity":0.5}"#;
    style.set_root_property_json("light", light).unwrap();
    assert_eq!(style.root_property_json("light").unwrap().as_deref(), Some(light));

    assert_fails(
        style.set_root_property_json("light", r#"{"anchor":7}"#),
        ErrorKind::InvalidArgument,
        r#"style root property "light""#,
    );
    assert_fails(
        style.set_root_property_json("light", "{"),
        ErrorKind::InvalidArgument,
        r#"style root property "light" is not valid JSON"#,
    );
    assert_eq!(style.root_property_json("light").unwrap().as_deref(), Some(light));

    style.set_root_property_json("light", "null").unwrap();
    assert_eq!(style.root_property_json("light").unwrap(), None);
}

#[test]
fn global_state_reads_back_defaults_and_set_properties() {
    let mut style = Style::new(StyleRegistry::with_builtins());
    style.load_json(r#"{"version":8,"sources":{},"layers":[],"state":{"theme":{"default":"light"}}}"#);
    assert_eq!(style.global_state_json(), r#"{"theme":"light"}"#);

    style.set_global_state_property_json("theme", r#"["dark",{"enabled":true}]"#).unwrap();
    assert_eq!(style.global_state_json(), r#"{"theme":["dark",{"enabled":true}]}"#);
    assert_fails(
        style.set_global_state_property_json("theme", "{not json"),
        ErrorKind::InvalidArgument,
        "not valid JSON",
    );
    assert_eq!(style.global_state_json(), r#"{"theme":["dark",{"enabled":true}]}"#);
    style.set_global_state_property_json("theme", "null").unwrap();
    assert_eq!(style.global_state_json(), r#"{"theme":"light"}"#);
}

fn root_property(style: &Style, name: &str) -> Option<String> {
    style.root_property_json(name).unwrap()
}

#[test]
fn the_light_and_the_transition_change_and_reset() {
    let mut style = loaded_style();
    assert_eq!(root_property(&style, "light"), None);
    // A style without a transition gets the default duration.
    assert_eq!(root_property(&style, "transition").as_deref(), Some(r#"{"duration":300}"#));

    style.set_root_property_json("light", r#"{"intensity":0.5,"anchor":"viewport"}"#).unwrap();
    assert_eq!(root_property(&style, "light").as_deref(), Some(r#"{"anchor":"viewport","intensity":0.5}"#));

    // The host's settings, which the style can't set, outlast its edits.
    let mut host = style.transition_options();
    host.enable_placement_transitions = false;
    host.easing = Some([0.0, 0.0, 0.25, 1.0]);
    style.apply(crate::Edit::SetTransition(host)).unwrap();
    style.set_root_property_json("transition", r#"{"delay":50,"duration":300}"#).unwrap();
    assert_eq!(root_property(&style, "transition").as_deref(), Some(r#"{"duration":300,"delay":50}"#));
    assert!(!style.transition_options().enable_placement_transitions);
    assert_eq!(style.transition_options().easing, host.easing);
    assert_fails(style.set_root_property_json("transition", "{"), ErrorKind::InvalidArgument, "not valid JSON");

    style.set_root_property_json("light", "null").unwrap();
    style.set_root_property_json("transition", "null").unwrap();
    assert_eq!(root_property(&style, "light"), None);
    assert_eq!(root_property(&style, "transition").as_deref(), Some(r#"{"duration":300}"#));
    assert!(!style.transition_options().enable_placement_transitions);
    assert_eq!(style.transition_options().easing, host.easing);
}

#[test]
fn the_sky_and_the_projection_change_and_reset() {
    let mut style = loaded_style();
    assert_eq!(root_property(&style, "sky"), None);
    assert_eq!(root_property(&style, "projection"), None);

    style.set_root_property_json("sky", r##"{"sky-color":"#ff0000","atmosphere-blend":0.5}"##).unwrap();
    assert_eq!(
        root_property(&style, "sky").as_deref(),
        Some(r#"{"sky-color":"rgba(255,0,0,1)","atmosphere-blend":0.5}"#)
    );
    style.set_root_property_json("projection", r#"{"type":"globe"}"#).unwrap();
    assert_eq!(root_property(&style, "projection").as_deref(), Some(r#"{"type":"globe"}"#));
    assert_eq!(
        style.projection().evaluate(0.0),
        crate::types::ProjectionDefinition::new(crate::types::ProjectionType::VerticalPerspective)
    );

    assert_fails(
        style.set_root_property_json("projection", r#"{"type":"cylinder"}"#),
        ErrorKind::InvalidArgument,
        r#"style root property "projection""#,
    );
    assert_fails(
        style.set_root_property_json("sky", r#"{"sky-color":7}"#),
        ErrorKind::InvalidArgument,
        r#"style root property "sky""#,
    );
    assert_eq!(root_property(&style, "projection").as_deref(), Some(r#"{"type":"globe"}"#));

    style.set_root_property_json("sky", "null").unwrap();
    style.set_root_property_json("projection", "null").unwrap();
    assert!(style.sky().is_none());
    assert_eq!(root_property(&style, "projection"), None);
}

#[test]
fn a_registered_projection_reads_back_by_its_name() {
    let mut style = loaded_style();
    style.set_root_property_json("projection", r#"{"type":"EPSG:3413"}"#).unwrap();
    assert_eq!(root_property(&style, "projection").as_deref(), Some(r#"{"type":"EPSG:3413"}"#));
    assert_eq!(style.projection().registered_name(), Some("EPSG:3413"));

    style.set_root_property_json("projection", r#"{"type":"mercator"}"#).unwrap();
    assert_eq!(root_property(&style, "projection").as_deref(), Some(r#"{"type":"mercator"}"#));
    assert_eq!(style.projection().registered_name(), None);
}

#[test]
fn the_projection_reads_the_global_state() {
    use crate::types::{ProjectionDefinition, ProjectionType};
    let globe = ProjectionDefinition::new(ProjectionType::VerticalPerspective);
    let mercator = ProjectionDefinition::new(ProjectionType::Mercator);
    let mut style = Style::new(StyleRegistry::with_builtins());
    style.load_json(
        r#"{"version":8,"sources":{},"layers":[],
            "state":{"projectionType":{"default":"vertical-perspective"},"theme":{"default":"light"}},
            "projection":{"type":["global-state","projectionType"]}}"#,
    );
    assert_eq!(style.projection().evaluate(0.0), globe);

    let before = Arc::clone(style.projection());
    style.set_global_state_property_json("projectionType", r#""mercator""#).unwrap();
    assert_eq!(style.projection().evaluate(0.0), mercator);
    assert!(!Arc::ptr_eq(&before, style.projection()), "a new projection, for the map to notice");

    let before = Arc::clone(style.projection());
    style.set_global_state_property_json("theme", r#""dark""#).unwrap();
    assert!(Arc::ptr_eq(&before, style.projection()), "a property the projection doesn't read");

    style.set_global_state_property_json("projectionType", "null").unwrap();
    assert_eq!(style.projection().evaluate(0.0), globe);

    style.set_global_state_property_json("projectionType", r#""mercator""#).unwrap();
    style.set_root_property_json("projection", r#"{"type":["global-state","projectionType"]}"#).unwrap();
    assert_eq!(style.projection().evaluate(0.0), mercator);

    style.set_root_property_json("state", r#"{"projectionType":{"default":"vertical-perspective"}}"#).unwrap();
    assert_eq!(style.projection().evaluate(0.0), globe);
}

#[test]
fn the_terrain_changes_resets_and_reads_back() {
    let dem_style = |terrain: &str| {
        format!(
            r#"{{"version":8,"sources":{{"dem":{DEM_SOURCE},"points":{EMPTY_GEOJSON_SOURCE}}},"layers":[],"terrain":{terrain}}}"#
        )
    };
    let mut style = Style::new(StyleRegistry::with_builtins());
    style.load_json(&dem_style(r#"{"source":"dem"}"#));
    assert_eq!(root_property(&style, "terrain").as_deref(), Some(r#"{"source":"dem","exaggeration":1.0}"#));
    style.load_json(&dem_style(r#"{"source":"dem","exaggeration":0.3}"#));
    assert_eq!(root_property(&style, "terrain").as_deref(), Some(r#"{"source":"dem","exaggeration":0.3}"#));

    style.set_root_property_json("terrain", r#"{"source":"dem","exaggeration":2.5}"#).unwrap();
    assert_eq!(root_property(&style, "terrain").as_deref(), Some(r#"{"source":"dem","exaggeration":2.5}"#));
    for (json, message) in [
        (r#"{"source":"points"}"#, "not a raster-dem source"),
        (r#"{"exaggeration":2}"#, "must have a source"),
        (r#"{"source":3}"#, "source must be a string"),
        (r#"{"source":"dem","exaggeration":"high"}"#, "exaggeration must be a number"),
        (r#"{"source":"dem","exaggeration":-1}"#, "exaggeration must be at least 0"),
        ("[]", "terrain must be an object"),
    ] {
        assert_fails(style.set_root_property_json("terrain", json), ErrorKind::InvalidArgument, message);
    }
    assert_eq!(root_property(&style, "terrain").as_deref(), Some(r#"{"source":"dem","exaggeration":2.5}"#));

    style.set_root_property_json("terrain", "null").unwrap();
    assert_eq!(root_property(&style, "terrain"), None);

    // A terrain that the style dropped as it loaded doesn't read back.
    style.load_json(&dem_style(r#"{"source":"points"}"#));
    assert_eq!(root_property(&style, "terrain"), None);
}

#[test]
fn a_new_state_resets_every_global_state_property() {
    let mut style = Style::new(StyleRegistry::with_builtins());
    style.load_json(r#"{"version":8,"sources":{},"layers":[],"state":{"theme":{"default":"light"}}}"#);
    assert_eq!(root_property(&style, "state").as_deref(), Some(r#"{"theme":{"default":"light"}}"#));
    style.set_global_state_property_json("theme", r#""dark""#).unwrap();

    style.set_root_property_json("state", r#"{"theme":{"default":"sepia"},"scale":{"default":2}}"#).unwrap();
    assert_eq!(style.global_state_json(), r#"{"scale":2,"theme":"sepia"}"#);
    assert_eq!(
        root_property(&style, "state").as_deref(),
        Some(r#"{"scale":{"default":2},"theme":{"default":"sepia"}}"#)
    );
    assert_fails(
        style.set_root_property_json("state", r#"{"theme":"sepia"}"#),
        ErrorKind::InvalidArgument,
        r#"state property "theme" must be an object"#,
    );

    style.set_root_property_json("state", "null").unwrap();
    assert_eq!(root_property(&style, "state"), None);
    assert_eq!(style.global_state_json(), "{}");
}

#[test]
fn other_root_properties_read_as_loaded_and_reject_changes() {
    let mut style = Style::new(StyleRegistry::with_builtins());
    style.load_json(r#"{"version":8,"name":"plain","sources":{},"layers":[],"zoom":3}"#);
    assert_eq!(root_property(&style, "version").as_deref(), Some("8"));
    assert_eq!(root_property(&style, "name").as_deref(), Some(r#""plain""#));
    assert_eq!(root_property(&style, "zoom").as_deref(), Some("3"));
    assert_eq!(root_property(&style, "sprite"), None);

    for (name, value) in [("zoom", "4"), ("sprite", r#""sprite""#), ("glyphs", r#""{fontstack}""#)] {
        assert_fails(style.set_root_property_json(name, value), ErrorKind::Unsupported, &format!("\"{name}\""));
    }
    assert_eq!(root_property(&style, "zoom").as_deref(), Some("3"));

    for name in ["layers", "sources", "Light", "fog"] {
        assert_fails(style.set_root_property_json(name, "{}"), ErrorKind::InvalidArgument, "not a style root property");
        assert_fails(style.root_property_json(name), ErrorKind::InvalidArgument, "not a style root property");
    }
}

#[test]
fn add_layer_json_accepts_any_source_kind_on_every_source_type() {
    use crate::expression::Functions;
    use crate::layer::dynamic::{DynamicLayerDesc, DynamicStyleLayerType};
    use crate::layer::{ErasedStyleLayerType, LayerTypeInfo, SourceKind};
    use crate::source::style_source_entry;
    use crate::sources::{GeoJsonSourceType, RasterDemSourceType};

    let any_type: &'static dyn ErasedStyleLayerType = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:any-source", source: SourceKind::Any, from_json: true },
        properties: Vec::new(),
        reports_content_elevation: false,
    })
    .unwrap();
    let registry = Arc::new(StyleRegistry::new(
        Functions::with_builtins(),
        [any_type],
        [style_source_entry::<GeoJsonSourceType>(), style_source_entry::<RasterDemSourceType>()],
        [],
        [],
    ));

    let mut style = Style::new(registry);
    style.load_json(r#"{"version":8,"sources":{},"layers":[]}"#);
    style.add_source_json("points", EMPTY_GEOJSON_SOURCE);
    style.add_source_json("dem", DEM_SOURCE);

    style.add_layer_json(r#"{"id":"any-geo","type":"test:any-source","source":"points"}"#, None).unwrap();
    style.add_layer_json(r#"{"id":"any-dem","type":"test:any-source","source":"dem"}"#, None).unwrap();
    assert_eq!(style.layers().len(), 2);
}
