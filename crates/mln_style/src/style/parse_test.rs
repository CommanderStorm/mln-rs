use std::path::PathBuf;

use tracing::Level;

use super::*;
use crate::feature::Value;
use crate::property::table::Kind;
use crate::tests::util::FixtureLog;

fn fixtures_dir() -> PathBuf {
    std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata/test/fixtures/style_parser")
}

/// The name of every `<name>.info.json` in the fixture directory.
fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".info.json").map(str::to_owned)
        })
        .collect();
    names.sort();
    names
}

/// The level of a fixture's severity.
fn fixture_level(severity: &str) -> Level {
    match severity {
        "ERROR" => Level::ERROR,
        "WARNING" => Level::WARN,
        "INFO" => Level::INFO,
        _ => panic!("unknown severity {severity}"),
    }
}

/// The target of this crate's records of a fixture's event: `ParseStyle` is
/// `mln_style::parse_style`.
fn fixture_target(event: &str) -> String {
    let mut target = String::from("mln_style::");
    for (i, c) in event.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            target.push('_');
        }
        target.push(c.to_ascii_lowercase());
    }
    target
}

/// Parses the fixture `name` and checks the records it logs against its
/// `.info.json`. Returns the failure, if any.
fn parse_style_fixture(name: &str) -> Result<(), String> {
    let base = fixtures_dir().join(name);
    let log = FixtureLog::new();

    let info_doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(base.with_extension("info.json")).unwrap()).unwrap();
    let style_json = std::fs::read_to_string(base.with_extension("style.json")).unwrap();

    let mut parser = Parser::new(&StyleRegistry::with_builtins());
    // A map logs a style that fails to parse, and the fixtures expect that record.
    if let Err(error) = parser.parse(&style_json) {
        tracing::error!(target: log_target::PARSE_STYLE, error = %format_args!("Failed to parse style: {error}"), "Style is invalid");
    }

    for (property_name, value) in info_doc.as_object().unwrap() {
        if let Some(js_log) = value.get("log") {
            for js_entry in js_log.as_array().unwrap() {
                let js_entry = js_entry.as_array().unwrap();
                let count = js_entry[0].as_u64().unwrap() as usize;
                let level = fixture_level(js_entry[1].as_str().unwrap());
                let target = fixture_target(js_entry[2].as_str().unwrap());
                let msg = js_entry[3].as_str().unwrap();
                // The fixtures name the parser's error text, which the log carries as a field.
                let observed = log.count(level, &target, &fixture_line(msg)) + log.count_error(level, &target, msg);
                if count != observed {
                    return Err(format!("{name}/{property_name}: Message: {msg}: expected {count}, got {observed}"));
                }
            }
        }
        let unchecked = log.unchecked();
        if !unchecked.is_empty() {
            return Err(format!("Unchecked Log Messages ({name}/{property_name}): {unchecked:?}"));
        }
    }
    Ok(())
}

/// A fixture's message as the log renders it: the layer a text-font warning
/// names is a field.
fn fixture_line(msg: &str) -> String {
    const TAIL: &str = " has an invalid value for text-font and will not render text. Output values must be contained as literals within the expression.";
    match msg.strip_prefix("Layer '").and_then(|rest| rest.split_once('\'')) {
        Some((layer_id, tail)) if tail == TAIL => {
            format!("Layer{TAIL} layer_id={layer_id}")
        }
        _ => msg.to_owned(),
    }
}

/// Each fixture logs the warnings and errors its `.info.json` lists, and no
/// others.
#[test]
fn each_fixture_logs_what_it_expects() {
    let names = fixture_names();
    assert_ne!(names, Vec::<String>::new());
    let mut failures = Vec::new();
    for name in &names {
        if let Err(failure) = parse_style_fixture(name) {
            failures.push(failure);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `sprite` is one URL, whose ID is `default`, or an array of IDs and URLs.
#[test]
fn sprite_is_a_url_or_an_array_of_them() {
    let default = ("default", "https://example.com/default/markers");
    let hiking = ("hiking", "https://example.com/hiking/markers");
    for (sprite, expected) in [
        (r#""https://example.com/default/markers""#, vec![default]),
        ("[]", vec![]),
        (r#"[{"id": "default", "url": "https://example.com/default/markers"}]"#, vec![default]),
        (
            r#"[{"id": "default", "url": "https://example.com/default/markers"},
                {"id": "hiking", "url": "https://example.com/hiking/markers"}]"#,
            vec![default, hiking],
        ),
    ] {
        let mut parser = Parser::new(&StyleRegistry::with_builtins());
        parser.parse(&format!(r#"{{"version": 8, "sprite": {sprite}}}"#)).unwrap();
        let sprites: Vec<_> =
            parser.sprites.iter().map(|sprite| (sprite.id.as_str(), sprite.sprite_url.as_str())).collect();
        assert_eq!(expected, sprites, "{sprite}");
    }
}

fn font_stacks(stacks: &[&[&str]]) -> VecSet<FontStack> {
    stacks.iter().map(|stack| stack.iter().map(|font| (*font).to_owned()).collect()).collect()
}

/// The font stacks are every stack a symbol layer with text can name.
#[test]
fn font_stacks_are_every_stack_a_label_can_use() {
    let mut parser = Parser::new(&StyleRegistry::with_builtins());
    let _ = parser.parse(&std::fs::read_to_string(fixtures_dir().join("font_stacks.json")).unwrap());
    assert_eq!(font_stacks(&[&["a"], &["a", "b"], &["a", "b", "c"]]), parser.font_stacks());

    let arial_helvetica = font_stacks(&[&["Arial"], &["Helvetica"]]);
    for (layout, expected) in [
        (r#"{"text-font": ["a"]}"#, font_stacks(&[])),
        (
            r#"{"text-field": "a", "text-font": ["case", ["==", "a", ["string", ["get", "text-font"]]],
                ["literal", ["Arial"]], ["literal", ["Helvetica"]]]}"#,
            arial_helvetica.clone(),
        ),
        (
            r#"{"text-field": "a", "text-font": ["match", ["get", "text-font"], "a",
                ["literal", ["Arial"]], ["literal", ["Helvetica"]]]}"#,
            arial_helvetica.clone(),
        ),
        (
            r#"{"text-field": "a", "text-font": ["array", "string", ["step", ["get", "text-font"],
                ["literal", ["Arial"]], 0, ["literal", ["Helvetica"]]]]}"#,
            arial_helvetica,
        ),
        // A stack read from the feature names no fonts to load.
        (r#"{"text-field": "a", "text-font": ["array", "string", ["get", "text-font"]]}"#, font_stacks(&[])),
    ] {
        let mut parser = Parser::new(&StyleRegistry::with_builtins());
        let _ = parser.parse(&format!(
            r#"{{"version": 8, "layers": [{{"id": "symbol", "type": "symbol", "source": "vector", "layout": {layout}}}]}}"#
        ));
        assert_eq!(expected, parser.font_stacks(), "{layout}");
    }
}

/// A `unicode-range` with a multibyte character where a range's `U+` goes is
/// invalid, not a panic, and the face keeps its valid ranges.
#[test]
fn a_unicode_range_with_a_multibyte_character_is_invalid() {
    let mut parser = Parser::new(&StyleRegistry::with_builtins());
    parser
        .parse(
            r#"{
        "version": 8,
        "font-faces": {
            "Face": [{ "url": "face.ttf", "unicode-range": ["Ué0-FF", "U+0-FF"] }]
        }
    }"#,
        )
        .unwrap();
    let faces = parser.font_faces.unwrap();
    assert_eq!(faces.len(), 1);
    assert_eq!(faces[0].ranges, vec![(0, 0xFF)]);
}

#[test]
fn fallback_font_faces_need_a_url_and_valid_ranges() {
    let faces = parse_fallback_font_faces(
        r#"[{"url": "a.ttf", "unicode-range": ["U+1000-109F", "U+A9E0-A9FF"]}, {"url": "b.ttf"}]"#,
    )
    .unwrap();
    assert_eq!(faces.len(), 2);
    assert_eq!(faces[0].name, "");
    assert_eq!(faces[0].url, "a.ttf");
    assert_eq!(faces[0].ranges, vec![(0x1000, 0x109F), (0xA9E0, 0xA9FF)]);
    assert_eq!(faces[1].ranges, vec![(0, 0x0010_FFFF)]);

    assert!(parse_fallback_font_faces("{}").is_err());
    assert!(parse_fallback_font_faces("[1]").is_err());
    assert!(parse_fallback_font_faces(r#"[{"unicode-range": ["U+0-FF"]}]"#).is_err());
    assert!(parse_fallback_font_faces(r#"[{"url": "a.ttf", "unicode-range": ["U+XYZ-FF"]}]"#).is_err());
}

/// A document nested past 127 levels is refused, however deep, without
/// overflowing the stack.
#[test]
fn nesting_past_the_depth_limit_is_refused() {
    let parse = |depth: usize| {
        let json = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        Parser::new(&StyleRegistry::with_builtins()).parse(&json).unwrap_err().to_string()
    };

    assert_eq!(parse(127), "style must be an object");
    assert_eq!(parse(128), "recursion limit exceeded at line 1 column 128");
    // Deep enough to overflow the stack if the parser recursed through it all.
    assert!(parse(1_000_000).starts_with("recursion limit exceeded"));
}

/// The JSON depth limit is what bounds how deeply expressions and filters
/// nest, so the deepest style it admits parses on a 1 MiB stack, the browser
/// build's default. "interpolate" uses the most stack per level.
#[test]
fn deepest_admitted_style_parses_on_a_1_mib_stack() {
    let nest =
        |wrap: &str, base: &str, depth: usize| (0..depth).fold(base.to_owned(), |inner, _| wrap.replace('X', &inner));
    let style = |depth: usize| {
        let filter = nest(r#"["all", X, ["==", ["get", "a"], 1]]"#, r#"["==", ["get", "a"], 1]"#, depth);
        let radius =
            nest(r#"["interpolate", ["linear"], ["get", "a"], 0, X, 1, 0]"#, r#"["number", ["get", "a"]]"#, depth);
        format!(
            r#"{{"version": 8, "sources": {{"s": {{"type": "vector", "tiles": ["http://example.com/{{z}}/{{x}}/{{y}}"]}}}},
                "layers": [{{"id": "c", "type": "circle", "source": "s", "source-layer": "l",
                             "filter": {filter}, "paint": {{"circle-radius": {radius}}}}}]}}"#
        )
    };
    let fits = |depth: usize| serde_json::from_str::<serde_json::Value>(&style(depth)).is_ok();
    let depth = (0..200).take_while(|&depth| fits(depth)).last().unwrap();
    assert!(depth >= 120, "{depth}");

    let json = style(depth);
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || {
            let mut parser = Parser::new(&StyleRegistry::with_builtins());
            parser.parse(&json).unwrap();
            assert_eq!(parser.layers.len(), 1);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A layout or paint property that a layer can't set is skipped with a
/// warning; the layer keeps its other properties. That holds for a layer that
/// refers to another with `ref` too.
#[test]
fn invalid_properties_are_skipped() {
    let log = FixtureLog::new();
    let mut parser = Parser::new(&StyleRegistry::with_builtins());
    parser
        .parse(
            r#"{
        "version": 8,
        "sources": {"s": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}},
        "layers": [
            {"id": "a", "type": "circle", "source": "s",
             "layout": {"visibility": "maybe", "circle-sort-key": 1},
             "paint": {"circle-color": "not a color", "circle-foo": 1, "circle-radius": 5}},
            {"id": "b", "ref": "a", "paint": {"circle-opacity": "opaque", "circle-radius": 7}}
        ]
    }"#,
        )
        .unwrap();

    let ids: Vec<_> = parser.layers.iter().map(Layer::id).collect();
    assert_eq!(ids, ["a", "b"]);
    let property = |layer: usize, name: &str| {
        let property = parser.layers[layer].property(name);
        (property.kind(), property.value().clone())
    };
    assert_eq!(property(0, "circle-radius"), (Kind::Constant, Value::Double(5.0)));
    assert_eq!(property(0, "circle-sort-key"), (Kind::Constant, Value::Double(1.0)));
    assert_eq!(property(0, "circle-color").0, Kind::Undefined);
    assert_eq!(property(0, "visibility").0, Kind::Undefined);
    assert_eq!(property(1, "circle-radius"), (Kind::Constant, Value::Double(7.0)));
    assert_eq!(property(1, "circle-opacity").0, Kind::Undefined);

    let mut warnings: Vec<_> = log.messages().into_iter().map(|message| message.msg).collect();
    warnings.sort();
    assert_eq!(
        warnings,
        [
            "Layer property is invalid error=layer 'a' doesn't support property 'circle-foo'",
            "Layer property is invalid error=value must be a number",
            "Layer property is invalid error=value must be a valid color",
            "Layer property is invalid error=value must be a valid enumeration value",
        ],
    );
}
