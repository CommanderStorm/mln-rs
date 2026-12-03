use super::*;
use crate::expression::{Functions, create_expression_from_str};

fn parse(json: &str) -> Expr {
    create_expression_from_str(json, &Functions::with_builtins()).unwrap_or_else(|| panic!("{json} fails to parse"))
}

const POINT: &str = r#"{"type": "Point", "coordinates": [24.9, 60.2]}"#;
const POLYGON: &str = r#"{"type": "Polygon", "coordinates": [[[0, 0], [5, 0], [5, 5], [0, 0]]]}"#;

/// An expression depends on what its operators read, and on what its
/// children depend on.
#[test]
fn dependencies_are_the_inputs_an_expression_reads() {
    let feature = Dependency::FEATURE;
    let cases = [
        (r#"["+", 1, 2]"#.to_owned(), Dependency::NONE),
        (r#"["number", ["get", "x"]]"#.to_owned(), feature),
        (r#"["id"]"#.to_owned(), feature),
        (r#"["zoom"]"#.to_owned(), Dependency::ZOOM),
        (r#"["case", ["==", ["get", "a"], 1], ["zoom"], 0]"#.to_owned(), feature | Dependency::ZOOM),
        (r#"["step", 0, 0, 1, ["number", ["id"]]]"#.to_owned(), feature),
        (r#"["to-color", ["string", ["get", "color"]]]"#.to_owned(), feature),
        (r#"["feature-state", "hover"]"#.to_owned(), feature | Dependency::FEATURE_STATE),
        (r#"["global-state", "mode"]"#.to_owned(), Dependency::GLOBAL_STATE),
        (r#"["elevation"]"#.to_owned(), Dependency::ELEVATION),
        (r#"["heatmap-density"]"#.to_owned(), Dependency::PROPERTY_INPUT),
        (r#"["line-progress"]"#.to_owned(), Dependency::PROPERTY_INPUT),
        (r#"["image", "airport-11"]"#.to_owned(), Dependency::IMAGE),
        (r#"["image", ["get", "icon"]]"#.to_owned(), Dependency::IMAGE | feature),
        (r#"["semiliteral", [["get", "x"], ["zoom"]]]"#.to_owned(), feature | Dependency::ZOOM),
        (format!(r#"["distance", {POINT}]"#), feature),
        (format!(r#"["within", {POLYGON}]"#), feature),
        // A collator's locale resolves where the expression evaluates, so
        // it doesn't fold.
        (r#"["resolved-locale", ["collator", {"locale": "de"}]]"#.to_owned(), feature),
        (
            r#"["resolved-locale", ["collator", {"case-sensitive": [">", 1, ["zoom"]], "locale": "en-us"}]]"#
                .to_owned(),
            feature | Dependency::ZOOM,
        ),
    ];
    for (json, expected) in cases {
        assert_eq!(parse(&json).dependencies(), expected, "{json}");
    }
}

#[test]
fn global_state_refs_are_the_names_global_state_reads() {
    let refs = |json: &str| {
        let mut refs = VecSet::new();
        collect_global_state_refs(&parse(json), &mut refs);
        refs.into_iter().collect::<Vec<_>>()
    };
    assert_eq!(
        refs(r#"["case", ["to-boolean", ["global-state", "b"]], ["to-number", ["global-state", "a"]], 0]"#),
        ["a", "b"]
    );
    assert_eq!(refs(r#"["to-number", ["get", "width"]]"#), Vec::<String>::new());
}

#[test]
fn unknown_refs_or_changes_count_as_intersecting() {
    let set = |keys: &[&str]| keys.iter().map(|&key| key.to_owned()).collect::<VecSet<_>>();
    let refs = set(&["a", "b"]);
    assert!(global_state_refs_intersect(Some(&refs), Some(&set(&["b", "c"]))));
    assert!(!global_state_refs_intersect(Some(&refs), Some(&set(&["c", "d"]))));
    assert!(global_state_refs_intersect(None, Some(&set(&["c"]))));
    assert!(global_state_refs_intersect(Some(&refs), None));
}

/// The keys come back only when they and the geometry type are all the
/// expression reads of a feature.
#[test]
fn feature_property_keys_are_all_a_groupable_expression_reads() {
    let cases = [
        (r#"["==", ["get", "b"], ["get", "a"]]"#.to_owned(), Some(vec!["a", "b"])),
        (r#"["all", ["==", ["get", "a"], 1], ["!=", ["get", "a"], 2]]"#.to_owned(), Some(vec!["a"])),
        (r#"["all", ["==", ["geometry-type"], "Point"], ["==", ["get", "a"], 1]]"#.to_owned(), Some(vec!["a"])),
        (r#"["==", ["zoom"], 1]"#.to_owned(), Some(vec![])),
        (r#"["==", ["id"], 1]"#.to_owned(), None),
        (r#"["==", ["feature-state", "hover"], true]"#.to_owned(), None),
        (r#"["==", ["get", ["to-string", ["get", "key"]]], 1]"#.to_owned(), None),
        (r#"["to-boolean", ["properties"]]"#.to_owned(), None),
        (format!(r#"["within", {POLYGON}]"#), None),
    ];
    for (json, expected) in cases {
        let expected = expected.map(|keys| keys.into_iter().map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(feature_property_keys(&parse(&json)), expected, "{json}");
    }
}
