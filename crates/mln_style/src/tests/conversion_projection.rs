use approx::{assert_abs_diff_eq, assert_ulps_eq};

use super::util::parse_json;
use crate::conversion::{Convertible, Error};
use crate::error::ErrorKind;
use crate::expression::Functions;
use crate::feature::Value;
use crate::projection::{Projection, convert_projection};
use crate::property::table::Kind;
use crate::property::value::{PropertyValue, StyleValue as _};
use crate::subdivision_granularity::SubdivisionGranularitySetting;
use crate::types::ProjectionDefinition;

fn definition(name: &str) -> ProjectionDefinition {
    ProjectionDefinition::from_name(name)
}

fn between(from: &str, to: &str, transition: f64) -> ProjectionDefinition {
    ProjectionDefinition::between_names(from, to, transition)
}

// gtest: StyleConversion.RegisteredProjection
#[test]
fn registered_projection() {
    let mut error = Error::default();
    let parse_projection = |src: &str, error: &mut Error| {
        let json = parse_json(src);
        convert_projection(&Convertible::from(&json), &Functions::with_builtins(), error)
    };

    {
        let projection = parse_projection(r#"{"type":"identity"}"#, &mut error).expect("projection");
        assert_eq!(Some("identity"), projection.registered_name());
        // A registered projection draws flat, as Mercator does.
        assert_eq!(definition("mercator"), projection.evaluate(3.0));
        assert_eq!(SubdivisionGranularitySetting::none(), projection.subdivision_granularity());
    }

    {
        let projection = parse_projection(r#"{"type":"EPSG:3413"}"#, &mut error).expect("projection");
        assert_eq!(Some("EPSG:3413"), projection.registered_name());
        assert!(projection.type_().is_undefined());
        assert_eq!(Kind::Constant, projection.property("type").kind());
        assert_eq!(Value::String("EPSG:3413".to_owned()), *projection.property("type").value());
    }

    {
        let mut projection = parse_projection(r#"{"type":"EPSG:3413"}"#, &mut error).expect("projection");
        projection.set_type(PropertyValue::Constant(definition("globe")));
        assert_eq!(None, projection.registered_name());
        assert_eq!(Value::String("globe".to_owned()), *projection.property("type").value());
    }

    // Names without a colon are kept for built-in projections.
    assert!(parse_projection(r#"{"type":"equal-earth"}"#, &mut error).is_none());
    assert_eq!(
        "projection type must be mercator, vertical-perspective, globe, identity or a registered name with a colon",
        error.message
    );

    assert!(parse_projection(r#"{"type":["mercator","EPSG:3413",0.5]}"#, &mut error).is_none());
    assert_eq!(
        r#"the registered projection "EPSG:3413" works only as a plain name, not in a transition"#,
        error.message
    );

    // An expression takes built-in projections only.
    assert!(
        parse_projection(r#"{"type":["step",["zoom"],"EPSG:25832",10,"vertical-perspective"]}"#, &mut error).is_none()
    );
    assert_eq!(r#"[2]: Could not parse projectionDefinition from value '"EPSG:25832"'"#, error.message);
}

// gtest: StyleConversion.Projection
#[test]
fn projection() {
    let mut error = Error::default();
    let parse_projection = |src: &str, error: &mut Error| {
        let json = parse_json(src);
        convert_projection(&Convertible::from(&json), &Functions::with_builtins(), error)
    };

    {
        let projection = parse_projection("{}", &mut error).expect("projection");
        assert!(projection.type_().is_undefined());
        assert_eq!(definition("mercator"), projection.evaluate(3.0));
    }

    {
        let projection = parse_projection(r#"{"type":"globe"}"#, &mut error).expect("projection");
        assert!(projection.type_().is_constant());
        assert_eq!(definition("globe"), *projection.type_().as_constant().unwrap());
        // The preset is the vertical perspective until zoom 11, Mercator from
        // zoom 12, and blends in between.
        assert_eq!(definition("vertical-perspective"), projection.evaluate(3.0));
        assert_eq!(definition("vertical-perspective"), projection.evaluate(11.0));
        assert_eq!(between("vertical-perspective", "mercator", 0.5), projection.evaluate(11.5));
        assert_eq!(definition("mercator"), projection.evaluate(12.0));
        assert_eq!(definition("mercator"), projection.evaluate(16.0));
    }

    {
        let projection =
            parse_projection(r#"{"type":["vertical-perspective","mercator",0.25]}"#, &mut error).expect("projection");
        assert!(projection.type_().is_constant());
        assert_eq!(between("vertical-perspective", "mercator", 0.25), *projection.type_().as_constant().unwrap());
    }

    {
        let projection = parse_projection(
            r#"{"type":["interpolate",["linear"],["zoom"],10,"vertical-perspective",12,"mercator"]}"#,
            &mut error,
        )
        .expect("projection");
        assert!(projection.type_().is_expression());
        assert_eq!(definition("vertical-perspective"), projection.evaluate(9.0));
        assert_eq!(definition("vertical-perspective"), projection.evaluate(10.0));
        assert_eq!(between("vertical-perspective", "mercator", 0.5), projection.evaluate(11.0));
        assert_eq!(definition("mercator"), projection.evaluate(12.0));
        assert_eq!(definition("mercator"), projection.evaluate(13.0));
    }

    {
        // Stops that are already part way to the globe keep their share of it
        // between them.
        let projection = parse_projection(
            concat!(
                r#"{"type":["interpolate",["linear"],["zoom"],0,["literal",["mercator","vertical-perspective",0.25]],"#,
                r#"10,["literal",["mercator","vertical-perspective",0.25]]]}"#
            ),
            &mut error,
        )
        .expect("projection");
        assert!(projection.type_().is_expression());
        assert_ulps_eq!(0.25, projection.evaluate(0.0).transition_state());
        assert_ulps_eq!(0.25, projection.evaluate(2.5).transition_state());
        assert_ulps_eq!(0.25, projection.evaluate(5.0).transition_state());
        assert_ulps_eq!(0.25, projection.evaluate(10.0).transition_state());
    }

    {
        // A reversed stop three quarters of the way to the globe blends into
        // one a quarter of the way.
        let projection = parse_projection(
            concat!(
                r#"{"type":["interpolate",["linear"],["zoom"],0,["literal",["vertical-perspective","mercator",0.25]],"#,
                r#"10,["literal",["mercator","vertical-perspective",0.25]]]}"#
            ),
            &mut error,
        )
        .expect("projection");
        assert_ulps_eq!(0.75, projection.evaluate(0.0).transition_state());
        assert_ulps_eq!(0.625, projection.evaluate(2.5).transition_state());
        assert_ulps_eq!(0.5, projection.evaluate(5.0).transition_state());
        assert_ulps_eq!(0.25, projection.evaluate(10.0).transition_state());
    }

    {
        // An end that is the globe preset counts with its share at the zoom,
        // so above 12 it is Mercator.
        let projection =
            parse_projection(r#"{"type":["interpolate",["linear"],["zoom"],0,"mercator",20,"globe"]}"#, &mut error)
                .expect("projection");
        assert_abs_diff_eq!(0.25, projection.evaluate(5.0).transition_state(), epsilon = 1e-6);
        assert_abs_diff_eq!(0.575 * 0.5, projection.evaluate(11.5).transition_state(), epsilon = 1e-6);
        assert_eq!(definition("mercator"), projection.evaluate(15.0));
    }

    {
        let mut projection = parse_projection("{}", &mut error).expect("projection");
        let type_value = serde_json::json!("globe");
        assert!(
            projection.set_property("type", &Convertible::from(&type_value), &Functions::with_builtins()).is_none()
        );
        assert_eq!(definition("globe"), *projection.type_().as_constant().unwrap());
        assert!(
            projection.set_property("bogus", &Convertible::from(&type_value), &Functions::with_builtins()).is_some()
        );
        assert_eq!(Kind::Constant, projection.property("type").kind());
        assert_eq!(Value::String("globe".to_owned()), *projection.property("type").value());
    }

    {
        assert!(parse_projection("3", &mut error).is_none());
        assert_eq!("projection must be an object", error.message);
    }

    {
        assert!(parse_projection(r#"{"type":3}"#, &mut error).is_none());
        assert_eq!("value must be a string or an array of [from, to, transition]", error.message);
    }
}

// gtest: StyleConversion.ProjectionSubdivisionGranularity
#[test]
fn projection_subdivision_granularity() {
    let mut error = Error::default();
    let mut granularity = |src: &str| {
        let json = parse_json(src);
        let projection = convert_projection(&Convertible::from(&json), &Functions::with_builtins(), &mut error);
        projection.unwrap_or_else(|| panic!("{}", error.message)).subdivision_granularity()
    };
    // Only a style that never renders a globe keeps the flat, unsubdivided geometry.
    assert_eq!(SubdivisionGranularitySetting::none(), granularity("{}"));
    assert_eq!(SubdivisionGranularitySetting::none(), granularity(r#"{"type":"mercator"}"#));
    assert_eq!(SubdivisionGranularitySetting::globe(), granularity(r#"{"type":"globe"}"#));
    assert_eq!(SubdivisionGranularitySetting::globe(), granularity(r#"{"type":"vertical-perspective"}"#));
    assert_eq!(
        SubdivisionGranularitySetting::globe(),
        granularity(r#"{"type":["mercator","vertical-perspective",0]}"#)
    );
    assert_eq!(
        SubdivisionGranularitySetting::globe(),
        granularity(r#"{"type":["interpolate",["linear"],["zoom"],10,"vertical-perspective",12,"mercator"]}"#)
    );
}

/// GL JS's
/// [`map.setProjection({type: name})`](https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/src/ui/map.ts#L4882-L4886)
/// for a registered projection: the name alone, without a built-in
/// definition, which evaluates flat.
#[test]
fn a_registered_projection_is_set_by_its_name() {
    let mut projection = Projection::new();
    projection.set_registered_name("EPSG:3413").unwrap();
    assert_eq!(Some("EPSG:3413"), projection.registered_name());
    assert!(projection.type_().is_undefined());
    assert_eq!(definition("mercator"), projection.evaluate(5.0));

    // A built-in projection's name, or another name without a colon, names
    // no registered projection, and changes nothing.
    for name in ["globe", "orthographic"] {
        let kind = projection.set_registered_name(name).err().map(|error| error.kind);
        assert_eq!(Some(ErrorKind::InvalidArgument), kind, "{name}");
    }
    assert_eq!(Some("EPSG:3413"), projection.registered_name());
    projection.set_registered_name("identity").unwrap();
    assert_eq!(Some("identity"), projection.registered_name());

    projection.set_type(PropertyValue::Constant(definition("globe")));
    assert_eq!(None, projection.registered_name());
}
