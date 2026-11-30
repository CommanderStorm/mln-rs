use super::*;
use crate::conversion::Convertible;
use crate::expression::dsl::{get_str, literal, number};
use crate::expression::{Functions, ParsingContext, Type};
use crate::feature::Value as FeatureValue;
use crate::tests::util::{StubGeometryTileFeature, property_map};

/// Where the expression fails, as `number` does on a string, the property
/// takes the default it's evaluated with.
#[test]
fn falls_back_to_the_given_default_where_evaluation_fails() {
    let no_default = PropertyExpression::<f32>::from_expr(number(get_str("property"), None));
    let with_default =
        PropertyExpression::<f32>::from_expr(number(get_str("property"), Some(literal(Value::Number(0.0)))));
    for (value, expression, evaluated) in [
        (FeatureValue::Uint(1), &with_default, 1.0),
        (FeatureValue::Double(1.0), &with_default, 1.0),
        (FeatureValue::String("1".into()), &with_default, 0.0),
        (FeatureValue::String("1".into()), &no_default, 2.0),
    ] {
        let feature = StubGeometryTileFeature::new(property_map(&[("property", value.clone())]));
        assert_eq!(expression.evaluate(&EvaluationContext::from_feature(Some(&feature)), 2.0), evaluated, "{value:?}");
    }
}

/// The global state an evaluation carries wins; the captured one serves an
/// evaluation that carries none.
#[test]
fn captured_global_state_serves_where_the_evaluation_carries_none() {
    let functions = Functions::with_builtins();
    let json = serde_json::json!(["to-number", ["global-state", "width"]]);
    let mut ctx = ParsingContext::with_expected(&functions, Type::Number);
    let mut expression =
        PropertyExpression::<f32>::from_expr(ctx.parse_expression(&Convertible::from(&json), None).unwrap());
    assert_eq!(expression.global_state_refs(), Some(&VecSet::from(["width".to_owned()])));
    let width = |width: f64| GlobalStateMap::from([("width".to_owned(), FeatureValue::Double(width))]);

    assert_eq!(expression.evaluate(&EvaluationContext::new(0.0), 0.0), 0.0);
    assert_eq!(expression.evaluate(&EvaluationContext::new(0.0).with_global_state(Some(&width(3.0))), 0.0), 3.0);
    expression.capture_global_state(Some(Arc::new(width(3.0))));
    assert_eq!(expression.evaluate(&EvaluationContext::new(0.0), 0.0), 3.0);
    assert_eq!(expression.evaluate(&EvaluationContext::new(0.0).with_global_state(Some(&width(7.0))), 0.0), 7.0);

    let plain = PropertyExpression::<f32>::from_expr(number(get_str("width"), None));
    assert_eq!(plain.global_state_refs(), None);
}
