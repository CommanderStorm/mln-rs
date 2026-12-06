//! A formatted section's `text-color` overriding a symbol layer's.

use std::sync::Arc;

use super::util::{StubGeometryTileFeature, parse_json, property_map};
use crate::collections::VecSet;
use crate::color::Color;
use crate::conversion::Convertible;
use crate::expression::dsl::{get_str, string, to_color};
use crate::expression::formatted::{Formatted, FormattedSection};
use crate::expression::value::{ObjectType, Value};
use crate::expression::{Dependency, EvaluationContext, Expr, Functions, GlobalStateMap, ParsingContext, Type};
use crate::feature::Value as FeatureValue;
use crate::layer::LayerStyle;
use crate::layers::symbol_layer::{SymbolLayerPaintPropertyOverrides, format_section_override, set_overrides};
use crate::layers::{Symbol, SymbolLayoutProperties, SymbolPaintProperties};
use crate::property::convert::convert_property_value;
use crate::property::evaluated::Evaluated;
use crate::property::expression::PropertyExpression;
use crate::property::set::{TransitionableValue, TransitioningValue};
use crate::property::stage::{PossiblyEvaluated, Transitioning, Unevaluated};
use crate::property::table::layout_properties_differ;
use crate::property::value::PropertyValue;

fn per_feature(expression: PropertyExpression<Color>) -> Evaluated<Color> {
    Evaluated::PerFeature { expression, default: Color::default() }
}

fn text_color_override(default: Evaluated<Color>) -> PropertyExpression<Color> {
    PropertyExpression::new(Arc::new(format_section_override(default, "text-color".to_owned())))
}

fn label_color_state() -> Arc<GlobalStateMap> {
    Arc::new(GlobalStateMap::from([("labelColor".to_owned(), FeatureValue::String("red".to_owned()))]))
}

fn label_color_expression() -> PropertyExpression<Color> {
    let json = parse_json(r#"["to-color", ["global-state", "labelColor"]]"#);
    let mut ctx = ParsingContext::with_expected(&Functions::with_builtins(), Type::Color);
    PropertyExpression::from_expr(ctx.parse_expression(&Convertible::from(&json), None).unwrap())
}

fn feature_color() -> Evaluated<Color> {
    per_feature(PropertyExpression::from_expr(to_color(string(get_str("color"), None), None)))
}

/// A section's `text-color` wins; elsewhere the layer's own value shows,
/// with the global state it captured where the evaluation carries none.
#[test]
fn a_section_overrides_the_layers_text_color() {
    let red_feature = StubGeometryTileFeature::new(property_map(&[("color", FeatureValue::String("red".to_owned()))]));
    let blue_section = Value::Object(ObjectType::from([("text-color".to_owned(), Value::Color(Color::blue()))]));
    let plain = EvaluationContext::from_feature(Some(&red_feature));
    let in_section = plain.with_formatted_section(Some(&blue_section));

    let mut captured = label_color_expression();
    captured.capture_global_state(Some(label_color_state()));
    for (default, plain_color) in [
        (Evaluated::Constant(Color::green()), Color::green()),
        (feature_color(), Color::red()),
        (per_feature(captured), Color::red()),
    ] {
        let expression = text_color_override(default);
        assert_eq!(expression.evaluate(&plain, Color::default()), plain_color);
        assert_eq!(expression.evaluate(&in_section, Color::default()), Color::blue());
    }

    // An override reads each feature's section, even over a constant.
    let constant = text_color_override(Evaluated::Constant(Color::green()));
    assert_eq!(constant.dependencies(), Dependency::OVERRIDE | Dependency::FEATURE);
}

#[test]
fn overrides_differ_by_their_default_and_property() {
    let override_of = |default: Evaluated<Color>, property: &str| format_section_override(default, property.to_owned());
    let red_text: Expr = override_of(Evaluated::Constant(Color::red()), "text-color");
    let green_text = override_of(Evaluated::Constant(Color::green()), "text-color");
    assert_ne!(red_text, green_text);
    assert_ne!(green_text, override_of(Evaluated::Constant(Color::green()), "text-halo-color"));
    assert_ne!(red_text, override_of(feature_color(), "text-color"));
    assert_eq!(red_text, override_of(Evaluated::Constant(Color::red()), "text-color"));
}

/// A `text-field` whose section overrides `text-color`.
fn overridden_text_field() -> SymbolLayoutProperties<Unevaluated> {
    let mut formatted = Formatted::from_plain("");
    formatted.sections.push(FormattedSection::new("section text".to_owned(), None, None, Some(Color::green())));
    SymbolLayoutProperties::<Unevaluated> {
        text_field: PropertyValue::Constant(formatted),
        ..SymbolLayoutProperties::<Unevaluated>::default()
    }
}

/// A `text-field` overrides `text-color` where a section of it sets one: a
/// constant's section, a `format` section, or one nested in another
/// expression.
#[test]
fn a_text_field_overrides_text_color_where_a_section_sets_it() {
    let field = |json: &str| {
        let mut error = crate::conversion::Error::default();
        convert_property_value::<Formatted>(
            &Convertible::from(&parse_json(json)),
            &mut error,
            true,
            false,
            <Formatted as crate::expression::ValueConverter>::INTERPOLATED,
            &Functions::with_builtins(),
        )
        .unwrap_or_else(|| panic!("{json}: {}", error.message))
    };
    let overrides = SymbolLayerPaintPropertyOverrides::has_overrides;
    assert!(!overrides(&PropertyValue::Undefined));
    assert!(!overrides(&PropertyValue::Constant(Formatted::from_plain(""))));
    assert!(overrides(&overridden_text_field().text_field));
    for (json, expected) in [
        (r#"["format", ["get", "name"], {}]"#, false),
        (r#"["format", ["get", "name"], {"text-color": "red"}]"#, true),
        (
            r#"["match", ["get", "x"], "a", ["format", "first", {}], ["format", "second", {"text-color": "blue"}]]"#,
            true,
        ),
        (r#"["match", ["get", "x"], "a", ["format", "first", {}], ["format", "second", {}]]"#, false),
    ] {
        let value = field(json);
        assert_eq!(overrides(&value), expected, "{json}");
        let expression = value.as_expression().expect("an expression").clone();
        assert_eq!(overrides(&per_feature_formatted(expression)), expected, "{json} evaluated");
    }
}

fn per_feature_formatted(expression: PropertyExpression<Formatted>) -> Evaluated<Formatted> {
    Evaluated::PerFeature { expression, default: Formatted::default() }
}

/// While a section may override it, a change of the paint `text-color` is a
/// layout change.
#[test]
fn an_overridable_text_color_change_is_a_layout_change() {
    let text_color = |color: Color| TransitionableValue::new(PropertyValue::Constant(color));
    let mut current = LayerStyle::<Symbol>::new(String::new(), String::new());
    let mut updated = current.clone();
    current.paint.text_color = text_color(Color::green());
    updated.paint.text_color = text_color(Color::green());
    assert!(!layout_properties_differ(&current, &updated, true));
    current.paint.text_color = text_color(Color::red());
    assert!(layout_properties_differ(&current, &updated, true));
    assert!(!layout_properties_differ(&current, &updated, false));
}

/// A `text-color` that reads only global state, evaluated to a constant,
/// keeps that dependency, its keys and the state under the override.
#[test]
fn an_overridden_global_state_text_color_keeps_its_state() {
    let mut paint = SymbolPaintProperties::<PossiblyEvaluated> {
        text_color: Evaluated::Constant(Color::red()),
        ..SymbolPaintProperties::<PossiblyEvaluated>::default()
    };
    let transitioning = SymbolPaintProperties::<Transitioning> {
        text_color: TransitioningValue::new(PropertyValue::Expression(label_color_expression())),
        ..SymbolPaintProperties::<Transitioning>::default()
    };
    set_overrides(&overridden_text_field(), &mut paint, &transitioning, Some(&label_color_state()));

    let Evaluated::PerFeature { expression, .. } = &paint.text_color else {
        panic!("not per feature: {:?}", paint.text_color);
    };
    assert!(expression.dependencies().intersects(Dependency::GLOBAL_STATE));
    assert_eq!(expression.global_state_refs(), Some(&VecSet::from(["labelColor".to_owned()])));
    let feature = StubGeometryTileFeature::new(property_map(&[]));
    assert_eq!(
        expression.evaluate(&EvaluationContext::with_zoom_feature(0.0, Some(&feature)), Color::black()),
        Color::red()
    );
}
