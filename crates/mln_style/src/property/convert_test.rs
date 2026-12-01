use super::*;
use crate::expression::dsl::{format, get, literal_str};
use crate::expression::{EvaluationContext, Formatted};
use crate::feature::Value;
use crate::tests::util::{StubGeometryTileFeature, parse_json, property_map};
use crate::types::{LineJoinType, VariableAnchorOffsetCollection};

fn convert_json<T>(json: &str, allow_data_expressions: bool) -> Result<PropertyValue<T>, String>
where
    T: Converter + ValueConverter + Clone,
{
    let mut error = Error::default();
    let value = parse_json(json);
    convert_property_value::<T>(
        &Convertible::from(&value),
        &mut error,
        allow_data_expressions,
        false,
        T::INTERPOLATED,
        &Functions::with_builtins(),
    )
    .ok_or(error.message)
}

#[test]
fn a_constant_expression_becomes_a_constant() {
    let converted = convert_json::<[f32; 2]>(r#"["literal", [1, 2]]"#, false).unwrap();
    assert_eq!(Some(&[1.0, 2.0]), converted.as_constant());
}

/// A number expression that evaluates to NaN takes the property's default,
/// whether it folds to a constant or reads the feature.
#[test]
fn nan_takes_the_default() {
    let feature = StubGeometryTileFeature::new(property_map(&[("x", Value::Double(-1.0))]));
    let context = EvaluationContext::from_feature(Some(&feature));
    for json in [r#"["sqrt", -1]"#, r#"["sqrt", ["get", "x"]]"#] {
        let converted = convert_json::<f32>(json, true).unwrap_or_else(|error| panic!("{json}: {error}"));
        assert_eq!(converted.as_expression().expect(json).evaluate(&context, 16.0), 16.0, "{json}");
    }
}

#[test]
fn an_invalid_value_is_refused_with_a_reason() {
    for (json, error) in [
        (r#"{"stops":[]}"#, "function must have at least one stop"),
        (r#"{"stops":[1]}"#, "function stop must be an array"),
        (r#"{"stops":[[]]}"#, "function stop must have two elements"),
        (r#"{"stops":[[0,1,2]]}"#, "function stop must have two elements"),
        (r#"{"stops":[[0,"x"]]}"#, "Expected number but found string instead."),
        ("{}", "function value must specify stops"),
        ("[]", "value must be a number"),
        (r#"{"stops":[[0,0]],"base":false}"#, "function base must be a number"),
        (r#"{"stops":[[0,0]],"default":"x"}"#, r#"wrong type for "default": value must be a number"#),
        (r#"["get", "x"]"#, "data expressions not supported"),
    ] {
        assert_eq!(Err(error.to_owned()), convert_json::<f32>(json, false).map(|_| ()), "{json}");
    }
    assert!(convert_json::<f32>(r#"{"stops":[[-1,-1]]}"#, false).is_ok());
}

/// A formatted property's identity function formats the property it reads.
#[test]
fn a_formatted_identity_function_formats_the_property() {
    let converted = convert_json::<Formatted>(r#"{"property": "name", "type": "identity"}"#, true).unwrap();
    assert_eq!(
        converted.as_expression().unwrap().expression().serialize(),
        format(get(literal_str("name"))).serialize()
    );
}

/// An identity function's `default` replaces a feature value that doesn't
/// convert to the property's type, not only a missing one.
#[test]
fn an_identity_default_replaces_a_value_that_doesnt_convert() {
    let feature = StubGeometryTileFeature::new(property_map(&[("p", Value::String("bogus".to_owned()))]));
    let context = EvaluationContext::from_feature(Some(&feature));

    let join = convert_json::<LineJoinType>(r#"{"type": "identity", "property": "p", "default": "bevel"}"#, true);
    assert_eq!(join.unwrap().as_expression().unwrap().evaluate(&context, LineJoinType::Miter), LineJoinType::Bevel);

    let default = parse_json(r#"["left", [1, 2]]"#);
    let default = convert::<VariableAnchorOffsetCollection>(&Convertible::from(&default), &mut Error::default());
    let offsets = convert_json::<VariableAnchorOffsetCollection>(
        r#"{"type": "identity", "property": "p", "default": ["left", [1, 2]]}"#,
        true,
    );
    let evaluated =
        offsets.unwrap().as_expression().unwrap().evaluate(&context, VariableAnchorOffsetCollection::default());
    assert_eq!(Some(evaluated), default);
}

/// A property's `interpolated` decides whether a zoom function without a
/// type blends or steps, and a scalar coerces to `numberArray` and
/// `colorArray` but not to `line-dasharray`.
#[test]
fn array_properties_interpolate_and_coerce_as_their_spec_says() {
    use crate::layer::Layer;
    use crate::layers::{Hillshade, Line};
    use crate::tests::util::{new_layer, style_of};
    use crate::types::{ColorArray, NumberArray};

    let set = |layer: &mut Layer, name: &str, json: &str| {
        let value = parse_json(json);
        layer.set_property(name, &Convertible::from(&value), None)
    };

    // Hillshade's numberArray and colorArray coerce scalars and interpolate.
    let mut hillshade = new_layer("hillshade", "h", "dem");
    for (property, json) in [
        ("hillshade-illumination-direction", "180"),
        ("hillshade-illumination-altitude", r#"["interpolate", ["linear"], ["zoom"], 0, 10, 10, 50]"#),
        ("hillshade-highlight-color", r##""#ff0000""##),
        ("hillshade-shadow-color", r#"{"stops": [[0, ["black", "white"]], [10, ["white", "black"]]]}"#),
    ] {
        assert!(set(&mut hillshade, property, json).is_none(), "{property}: {json}");
    }
    let paint = &style_of::<Hillshade>(&hillshade).paint;
    assert_eq!(paint.hillshade_illumination_direction.value.as_constant(), Some(&NumberArray::new(vec![180.0])));
    assert_eq!(
        paint
            .hillshade_illumination_altitude
            .value
            .as_expression()
            .unwrap()
            .evaluate(&EvaluationContext::new(5.0), NumberArray::default()),
        NumberArray::new(vec![30.0])
    );
    let gray = crate::color::Color::rgba(0.5, 0.5, 0.5, 1.0);
    assert_eq!(
        paint
            .hillshade_shadow_color
            .value
            .as_expression()
            .unwrap()
            .evaluate(&EvaluationContext::new(5.0), ColorArray::default()),
        ColorArray::new(vec![gray, gray])
    );

    // A property that doesn't interpolate steps through a zoom function
    // without a type and refuses an exponential one, and `line-dasharray`
    // refuses a bare number.
    let mut line = new_layer("line", "l", "src");
    assert!(set(&mut line, "line-dasharray", "2").is_some());
    for (property, stops) in
        [("line-dasharray", r"[[0, [1, 1]], [10, [4, 4]]]"), ("line-sort-key", "[[0, 0], [10, 10]]")]
    {
        assert!(
            set(&mut line, property, &format!(r#"{{"type": "exponential", "stops": {stops}}}"#)).is_some(),
            "{property} refuses an exponential function"
        );
        assert!(
            set(&mut line, property, &format!(r#"{{"stops": {stops}}}"#)).is_none(),
            "{property} steps through a function without a type"
        );
    }
    let line = style_of::<Line>(&line);
    assert_eq!(
        line.paint.line_dasharray.value.as_expression().unwrap().evaluate(&EvaluationContext::new(5.0), Vec::new()),
        vec![1.0, 1.0]
    );
    assert_eq!(line.layout.line_sort_key.as_expression().unwrap().evaluate(&EvaluationContext::new(5.0), -1.0), 0.0);

    // The arrays' implicit coercions keep their operators' names, and an
    // interpolated colorArray keeps its exact colors through serializing and
    // parsing again.
    let global = convert_json::<NumberArray>(r#"["global-state", "altitude"]"#, false).unwrap();
    assert_eq!(global.as_expression().unwrap().expression().operator(), "to-number-array");
    let global = convert_json::<ColorArray>(r#"["global-state", "highlight"]"#, false).unwrap();
    assert_eq!(global.as_expression().unwrap().expression().operator(), "to-color-array");
    let interpolated = convert_json::<ColorArray>(
        r#"["interpolate", ["linear"], ["zoom"], 0, ["rgba", 127.5, 127.5, 127.5, 1], 10, "white"]"#,
        false,
    )
    .unwrap();
    let before = interpolated.as_expression().unwrap().evaluate(&EvaluationContext::new(0.0), ColorArray::default());
    let serialized = interpolated.as_expression().unwrap().expression().serialize();
    let reparsed = convert_property_value::<ColorArray>(
        &Convertible::from(&serialized),
        &mut Error::default(),
        false,
        false,
        true,
        &Functions::with_builtins(),
    )
    .unwrap();
    assert_eq!(before, ColorArray::new(vec![gray]));
    assert_eq!(reparsed.as_expression().unwrap().evaluate(&EvaluationContext::new(0.0), ColorArray::default()), before);
}

/// Wide-gamut stops and `["rgba", ...]` stops preserve exact interpolation and
/// channel values across JSON serialization round-trips on both `color` and
/// `colorArray` properties, while `to-string` stays clipped to integer sRGB.
#[test]
fn wide_gamut_and_rgba_stops_round_trip_through_json() {
    use crate::color::Color;
    use crate::expression::value::{Value as ExprValue, to_string};
    use crate::types::ColorArray;

    for op in ["interpolate", "interpolate-hcl", "interpolate-lab", "interpolate-oklch", "interpolate-oklab"] {
        let color_json = format!(
            r#"["{op}", ["linear"], ["zoom"], 0, "color(display-p3 0 1 0)", 10, "color(display-p3 -0.1 -0.1 -0.1)"]"#
        );
        let original = convert_json::<Color>(&color_json, false).unwrap();
        let serialized = original.as_expression().unwrap().expression().serialize();
        let reparsed = convert_property_value::<Color>(
            &Convertible::from(&serialized),
            &mut Error::default(),
            false,
            false,
            true,
            &Functions::with_builtins(),
        )
        .unwrap();
        assert_eq!(reparsed.as_expression().unwrap().expression().serialize(), serialized, "{op}");
        for zoom in [0.0, 5.0, 10.0] {
            let cx = EvaluationContext::new(zoom);
            assert_eq!(
                reparsed.as_expression().unwrap().evaluate(&cx, Color::default()),
                original.as_expression().unwrap().evaluate(&cx, Color::default()),
                "{op} color at zoom {zoom}"
            );
        }

        let array_json = format!(
            r#"["{op}", ["linear"], ["zoom"], 0, ["literal", ["color(display-p3 0 1 0)", "rgba(9,0,0,0.2)"]], 10, ["literal", ["white", "color(display-p3 0 1 0 / 0)"]]]"#
        );
        let original = convert_json::<ColorArray>(&array_json, false).unwrap();
        let serialized = original.as_expression().unwrap().expression().serialize();
        let reparsed = convert_property_value::<ColorArray>(
            &Convertible::from(&serialized),
            &mut Error::default(),
            false,
            false,
            true,
            &Functions::with_builtins(),
        )
        .unwrap();
        assert_eq!(reparsed.as_expression().unwrap().expression().serialize(), serialized, "{op}");
        for zoom in [0.0, 5.0, 10.0] {
            let cx = EvaluationContext::new(zoom);
            assert_eq!(
                reparsed.as_expression().unwrap().evaluate(&cx, ColorArray::default()),
                original.as_expression().unwrap().evaluate(&cx, ColorArray::default()),
                "{op} colorArray at zoom {zoom}"
            );
        }
    }

    // `["rgba", 9, 0, 0, 0.2]` matches `"rgba(9,0,0,0.2)"` bit-for-bit across
    // `ColorArray` round-trips.
    let rgba_expr = convert_json::<ColorArray>(
        r#"["interpolate", ["linear"], ["zoom"], 0, ["rgba", 9, 0, 0, 0.2], 10, "white"]"#,
        false,
    )
    .unwrap();
    let expected = ColorArray::new(vec![Color::parse("rgba(9,0,0,0.2)").unwrap()]);
    let serialized = rgba_expr.as_expression().unwrap().expression().serialize();
    let reparsed = convert_property_value::<ColorArray>(
        &Convertible::from(&serialized),
        &mut Error::default(),
        false,
        false,
        true,
        &Functions::with_builtins(),
    )
    .unwrap();
    assert_eq!(
        rgba_expr.as_expression().unwrap().evaluate(&EvaluationContext::new(0.0), ColorArray::default()),
        expected
    );
    assert_eq!(
        reparsed.as_expression().unwrap().evaluate(&EvaluationContext::new(0.0), ColorArray::default()),
        expected
    );

    // `to-string` of a `ColorArray` stays sRGB-clipped with integer channels.
    let wide = ColorArray::new(vec![
        Color::parse("color(display-p3 0 1 0)").unwrap(),
        Color::parse("rgba(127.4, 0, 0, 0.5)").unwrap(),
    ]);
    assert_eq!(to_string(&ExprValue::ColorArray(wide)), r#"["rgba(0,255,0,1)","rgba(127,0,0,0.5)"]"#);
}

/// `["elevation"]` reads in the properties whose spec gives it, and fails in
/// the others, which have no elevation to give it.
#[test]
fn only_the_properties_that_give_the_elevation_read_it() {
    use crate::tests::util::new_layer;
    let color = r##"["interpolate", ["linear"], ["elevation"], 0, "#000000", 10, "#ffffff"]"##;
    for (layer_type, name, json, reads) in [
        ("fill-extrusion", "fill-extrusion-color", color, true),
        ("color-relief", "color-relief-color", color, true),
        ("fill-extrusion", "fill-extrusion-height", r#"["elevation"]"#, false),
        ("fill", "fill-color", color, false),
        ("line", "line-gradient", color, false),
        ("heatmap", "heatmap-color", color, false),
    ] {
        let mut layer = new_layer(layer_type, layer_type, "source");
        let value = parse_json(json);
        let error = layer.set_property(name, &Convertible::from(&value), None);
        if reads {
            assert!(error.is_none(), "{name}: {error:?}");
        } else {
            assert_eq!(
                error.map(|error| error.message),
                Some(r#""elevation" expressions not supported"#.to_owned()),
                "{name}"
            );
        }
    }
}
