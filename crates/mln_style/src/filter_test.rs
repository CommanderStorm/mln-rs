use super::*;
use crate::expression::value::{from_feature_value, stringify};
use crate::feature::Identifier;
use crate::geometry::FeatureType;
use crate::tests::util::{StubGeometryTileFeature, property_map};

fn convert(json: &str) -> Result<Filter, String> {
    let value: serde_json::Value = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
    let mut error = Error::default();
    convert_filter(&Convertible::from(&value), &Functions::with_builtins(), &mut error).ok_or(error.message)
}

fn feature(properties: &[(&str, Value)]) -> StubGeometryTileFeature {
    StubGeometryTileFeature::new(property_map(properties))
}

fn with_id(id: Identifier) -> StubGeometryTileFeature {
    StubGeometryTileFeature::with_id_type(id, FeatureType::Point, property_map(&[]))
}

fn of_type(type_: FeatureType) -> StubGeometryTileFeature {
    StubGeometryTileFeature::with_id_type(Identifier::Null, type_, property_map(&[]))
}

fn s(value: &str) -> Value {
    Value::String(value.to_owned())
}

/// Each filter selects the feature, or doesn't, as its row says.
#[track_caller]
fn assert_selects(rows: &[(&str, StubGeometryTileFeature, bool)]) {
    for (json, feature, expected) in rows {
        let filter = convert(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        let context = EvaluationContext::with_zoom_feature(0.0, Some(feature));
        assert_eq!(filter.evaluate(&context), *expected, "{json} on {:?}, {:?}", feature.properties, feature.id);
    }
}

/// A legacy filter's equality, membership and presence tests compare values
/// of one type only, and read `$type` and `$id` from the feature itself.
#[test]
fn legacy_filters_test_properties_types_and_ids() {
    let foo = |value: Value| feature(&[("foo", value)]);
    assert_selects(&[
        // A property equals null only where the feature has it.
        (r#"["==", "foo", null]"#, foo(Value::Null), true),
        (r#"["==", "foo", null]"#, foo(Value::Int(0)), false),
        (r#"["==", "foo", null]"#, foo(Value::Bool(false)), false),
        (r#"["==", "foo", null]"#, feature(&[]), false),
        (r#"["==", "foo", "bar"]"#, foo(s("bar")), true),
        (r#"["==", "foo", "bar"]"#, foo(s("baz")), false),
        // Any number type equals the number; nothing else does.
        (r#"["==", "foo", 0]"#, foo(Value::Int(0)), true),
        (r#"["==", "foo", 0]"#, foo(Value::Uint(0)), true),
        (r#"["==", "foo", 0]"#, foo(Value::Double(0.0)), true),
        (r#"["==", "foo", 0]"#, foo(Value::Int(1)), false),
        (r#"["==", "foo", 0]"#, foo(s("0")), false),
        (r#"["==", "foo", 0]"#, foo(Value::Bool(false)), false),
        (r#"["==", "foo", 0]"#, foo(Value::Null), false),
        (r#"["==", "foo", 0]"#, feature(&[]), false),
        (r#"["==", "foo", "0"]"#, foo(Value::Int(0)), false),
        (r#"["==", "foo", true]"#, foo(Value::Bool(true)), true),
        (r#"["==", "foo", false]"#, foo(Value::Bool(true)), false),
        (r#"["==", "bar", true]"#, foo(Value::Bool(true)), false),
        (r#"["==", "$type", "LineString"]"#, of_type(FeatureType::Point), false),
        (r#"["==", "$type", "LineString"]"#, of_type(FeatureType::LineString), true),
        (r#"["in", "$type", "LineString", "Polygon"]"#, of_type(FeatureType::Point), false),
        (r#"["in", "$type", "LineString", "Polygon"]"#, of_type(FeatureType::Polygon), true),
        (r#"["==", "$id", 1234]"#, with_id(Identifier::Uint(1234)), true),
        (r#"["==", "$id", "1234"]"#, with_id(Identifier::Uint(1234)), false),
        (r#"["==", "$id", 1234]"#, feature(&[("id", Value::Uint(1234))]), false),
        (r#"["in", "$id", "123", "1234", 1234]"#, with_id(Identifier::Uint(1234)), true),
        (r#"["in", "$id", "123", "1234", 1234]"#, with_id(Identifier::String("1234".into())), true),
        (r#"["in", "$id", "123", "1234", 1234]"#, with_id(Identifier::String("4321".into())), false),
        (r#"["in", "$id", "123", "1234", 1234]"#, feature(&[]), false),
        // A legacy `in` of one scalar tests the property, not a substring.
        (r#"["in", "foo", "bar"]"#, foo(s("bar")), true),
        (r#"["in", "foo", "bar"]"#, foo(s("barn")), false),
        // `in` without operands passes, as any one-member legacy filter but
        // `any` does.
        (r#"["in"]"#, feature(&[]), true),
        (r#"["any", ["in"]]"#, feature(&[]), true),
        (r#"["has", "foo"]"#, foo(Value::Int(0)), true),
        (r#"["has", "foo"]"#, foo(Value::Bool(false)), true),
        (r#"["has", "foo"]"#, feature(&[]), false),
        (r#"["has", "$id"]"#, feature(&[]), false),
        (r#"["!has", "foo"]"#, foo(Value::Int(1)), false),
        (r#"["!has", "foo"]"#, feature(&[]), true),
        (r#"["any"]"#, feature(&[]), false),
        (r#"["all"]"#, feature(&[]), true),
        (r#"["none"]"#, feature(&[]), true),
        (r#"["any", ["==", "foo", 0], ["==", "foo", 1]]"#, foo(Value::Int(1)), true),
        (r#"["all", ["==", "foo", 0], ["==", "foo", 1]]"#, foo(Value::Int(1)), false),
        (r#"["none", ["==", "foo", 0], ["==", "foo", 1]]"#, foo(Value::Int(1)), false),
        (r#"["none", ["==", "foo", 0]]"#, foo(Value::Int(1)), true),
    ]);
}

/// A legacy ordering holds only between two numbers or two strings, and
/// strings order by their characters.
#[test]
fn legacy_orderings_compare_two_numbers_or_two_strings() {
    let two = |value: Value| feature(&[("two", value)]);
    let id = |id: Identifier| with_id(id);
    let string_id = || Identifier::String("1".into());
    assert_selects(&[
        (r#"["<", "two", 2]"#, two(Value::Int(1)), true),
        (r#"["<", "two", 2]"#, two(Value::Int(2)), false),
        (r#"["<", "two", "2"]"#, two(s("1")), true),
        (r#"["<", "two", "2"]"#, two(Value::Int(1)), false),
        (r#"["<", "two", 2]"#, two(s("1")), false),
        (r#"["<=", "two", 2]"#, two(Value::Int(2)), true),
        (r#"["<=", "two", 2]"#, two(Value::Int(3)), false),
        (r#"["<=", "two", "2"]"#, two(s("2")), true),
        (r#"["<=", "two", "2"]"#, two(Value::Int(2)), false),
        (r#"[">", "two", 2]"#, two(Value::Int(3)), true),
        (r#"[">", "two", 2]"#, two(Value::Int(2)), false),
        (r#"[">", "two", "2"]"#, two(s("3")), true),
        (r#"[">", "two", "2"]"#, two(Value::Int(3)), false),
        (r#"[">=", "two", 2]"#, two(Value::Int(2)), true),
        (r#"[">=", "two", 2]"#, two(Value::Int(1)), false),
        (r#"[">=", "two", "2"]"#, two(s("2")), true),
        (r#"[">=", "two", 2]"#, two(s("3")), false),
        (r#"["<", "$id", 1234]"#, id(Identifier::Uint(1234)), false),
        (r#"["<=", "$id", 1234]"#, id(Identifier::Uint(1234)), true),
        (r#"[">", "$id", 123]"#, id(Identifier::Uint(1234)), true),
        (r#"[">", "$id", "1"]"#, id(Identifier::Uint(1234)), false),
        (r#"["<", "$id", "1234"]"#, id(string_id()), true),
        (r#"["<", "$id", "012"]"#, id(string_id()), false),
        (r#"[">", "$id", "234"]"#, id(string_id()), false),
        (r#"[">=", "$id", "012"]"#, id(string_id()), true),
        (r#"[">", "$id", 1]"#, id(string_id()), false),
    ]);
}

/// One expression child of `any` or `all` makes the whole filter an
/// expression, in which a legacy-looking comparison compares its literals.
/// A boolean or a two-member `has` reads alike in both syntaxes, so it
/// leaves the filter it sits in to its other children.
#[test]
fn a_filter_is_an_expression_when_any_child_is() {
    let position = |value: &str| feature(&[("position", s(value))]);
    let foo = |value: i64| feature(&[("foo", Value::Int(value))]);
    assert_selects(&[
        (r#"["any", ["==", ["get", "position"], "left"], ["==", "position", "left"]]"#, position("left"), true),
        (r#"["any", ["==", ["get", "position"], "left"], ["==", "position", "left"]]"#, position("right"), false),
        (r#"["all", ["==", "position", "position"], ["==", ["get", "position"], "left"]]"#, position("left"), true),
        (r#"["all", ["==", "position", "position"], ["==", ["get", "position"], "left"]]"#, position("right"), false),
        (
            r#"["any", ["==", "position", "position"], ["all", ["==", ["get", "position"], "left"]]]"#,
            position("right"),
            true,
        ),
        (r#"["all", true, ["has", "foo"], ["!in", "foo", 2]]"#, foo(1), true),
        (r#"["all", true, ["has", "foo"], ["!in", "foo", 2]]"#, foo(2), false),
        (r#"["all", true, ["has", "foo"], ["!in", "foo", 2]]"#, feature(&[]), false),
        (r#"["all", true, ["has", "foo"], ["!", ["in", ["get", "foo"], ["literal", [2]]]]]"#, foo(1), true),
        (r#"["all", true, ["has", "foo"], ["!", ["in", ["get", "foo"], ["literal", [2]]]]]"#, foo(2), false),
        (r#"["any", false, ["has", "foo"]]"#, foo(1), true),
    ]);
}

#[test]
fn invalid_filters_fail_with_a_message() {
    for (json, message) in [
        (r#""string""#, "filter value must be a non empty array"),
        (r#"["none", [1]]"#, "filter operator must be a string"),
        (r#"["!has", 1]"#, "filter property must be a string"),
        (r#"["==", 1, 2]"#, "filter property must be a string"),
        (r#"[">", "$type", "Point"]"#, "a geometry type can only be compared for equality"),
        (r#"["==", "$type", null]"#, "Cannot compare types 'string' and 'null'."),
        // With more or fewer than three members, a comparison is an
        // expression.
        (r#"["==", "$type"]"#, "Expected two or three arguments."),
        (r#"["==", "$type", "foo", "Point"]"#, "[3]: Expected collator but found string instead."),
        // A mixed filter's legacy child must type check as an expression.
        (
            r#"["any", ["all", ["==", ["geometry-type"], "LineString"]], ["==", "x", 1]]"#,
            "[2]: Cannot compare types 'string' and 'number'.",
        ),
    ] {
        assert_eq!(convert(json).err().as_deref(), Some(message), "{json}");
    }
}

/// A legacy filter serializes as written; an expression serializes as
/// parsed, so a constant one folds.
#[test]
fn serializes_a_legacy_filter_as_written_and_an_expression_as_parsed() {
    for (json, serialized) in [
        (r#"["any",["==","foo",0],["==","foo",1]]"#, r#"["any",["==","foo",0],["==","foo",1]]"#),
        (r#"["<=","two",2]"#, r#"["<=","two",2]"#),
        (r#"["==",["+",1,1],2]"#, "true"),
        (
            r#"["all",["==",["get","foo"],0],["==",["get","foo"],1]]"#,
            r#"["all",["==",["get","foo"],0],["==",["get","foo"],1]]"#,
        ),
    ] {
        let filter = convert(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        assert_eq!(stringify(&from_feature_value(&filter.serialize())), serialized, "{json}");
    }
}
