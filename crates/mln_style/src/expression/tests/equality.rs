//! Expressions compare equal when they parse from the same JSON, and unequal
//! when any part of them differs: each `<name>.a.json` and `<name>.b.json`
//! in `testdata/test/fixtures/expression_equality` differ in one place.

use std::path::PathBuf;

use super::parse_expression;
use crate::expression::value::Value;
use crate::expression::{Expr, dsl};

fn fixtures() -> PathBuf {
    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    PathBuf::from(package).join("testdata/test/fixtures/expression_equality")
}

fn parse_file(name: &str) -> Result<Expr, String> {
    let path = fixtures().join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    parse_expression(&serde_json::from_str(&text).unwrap()).map_err(|e| format!("{name}: {e}"))
}

fn check(name: &str) -> Result<(), String> {
    let a1 = parse_file(&format!("{name}.a.json"))?;
    let a2 = parse_file(&format!("{name}.a.json"))?;
    let b = parse_file(&format!("{name}.b.json"))?;
    if a1 != a2 {
        return Err(format!("{name}: a != a"));
    }
    if a1 == b {
        return Err(format!("{name}: a == b"));
    }
    // An expression of another kind of node.
    let other = if b.literal_value().is_some() { dsl::id() } else { dsl::literal(Value::Number(0.0)) };
    if b == other {
        return Err(format!("{name}: b == {}", other.operator()));
    }
    Ok(())
}

#[test]
fn expressions_equal_only_what_they_parse_alike() {
    let mut names: Vec<String> = std::fs::read_dir(fixtures())
        .unwrap()
        .filter_map(|entry| {
            entry.unwrap().file_name().into_string().unwrap().strip_suffix(".a.json").map(str::to_owned)
        })
        .collect();
    names.sort();
    assert_ne!(names, Vec::<String>::new());
    let failures: Vec<String> = names.iter().filter_map(|name| check(name).err()).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
