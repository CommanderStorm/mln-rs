//! The runner over generated suites, with a mock map.

#![expect(clippy::disallowed_types, reason = "single-threaded test harness")]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use mln_engine::image::encode_png;
use mln_engine::tile::feature::Feature;
use mln_style::bitmap::PremultipliedImage;
use mln_style::size::Size;

use crate::cli::{Arguments, Command, parse_arguments};
use crate::manifest::load;
use crate::operations::{Camera, FeatureSelector, Operation, parse_operations};
use crate::options::{MapMode, Query, TestOptions, parse_options};
use crate::padding::Padding;
use crate::report::Status;
use crate::runner::{RunResult, run};
use crate::test_map::{MapError, MapFactory, TestMap, TileId};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

fn solid(size: Size, rgba: [u8; 4]) -> PremultipliedImage {
    let mut image = PremultipliedImage::new(size);
    for pixel in image.data.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&rgba);
    }
    image
}

fn write(path: &Path, contents: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// Renders a solid image of the style's `mock-color`, which the operations
/// change: `setPaintProperty` of the layer "background"'s
/// `background-color` "white" makes it white, and a style whose color is
/// [1, 2, 3, 4] fails to render. Records each call.
struct MockMap {
    calls: Rc<RefCell<Vec<String>>>,
    size: Size,
    color: [u8; 4],
}

impl MockMap {
    fn log(&self, call: impl Into<String>) {
        self.calls.borrow_mut().push(call.into());
    }
}

impl TestMap for MockMap {
    fn reset(&mut self, options: &TestOptions, style: &str) -> Result<(), MapError> {
        let scale = |logical: u32| (logical as f32 * options.pixel_ratio) as u32;
        self.size = Size::new(scale(options.size.width), scale(options.size.height));
        let style: serde_json::Value = serde_json::from_str(style).unwrap();
        let color = style["mock-color"].as_array().unwrap();
        for (channel, value) in self.color.iter_mut().zip(color) {
            *channel = value.as_u64().unwrap() as u8;
        }
        self.log("reset");
        Ok(())
    }

    fn default_camera(&mut self) -> Result<Camera, MapError> {
        Ok(Camera { zoom: Some(1.0), ..Camera::default() })
    }

    fn apply(&mut self, operation: &Operation) -> Result<(), MapError> {
        match operation {
            Operation::Camera(camera) => self.log(format!("camera {:?}", camera.zoom)),
            Operation::SetLayerProperty { layer, name, value } => {
                self.log(format!("set {layer} {name} {value}"));
                if layer != "background" {
                    return Err(MapError::Failed(format!("Layer not found: {layer}")));
                }
                if value == "white" {
                    self.color = WHITE;
                } else if !value.is_string() {
                    return Err(MapError::Invalid(format!("{name} can't be {value}")));
                }
            }
            other => self.log(format!("{other:?}")),
        }
        Ok(())
    }

    fn render(&mut self) -> Result<PremultipliedImage, MapError> {
        self.log("render");
        if self.color == [1, 2, 3, 4] {
            return Err(MapError::Failed("mock render failure".to_owned()));
        }
        Ok(solid(self.size, self.color))
    }

    fn tile_cover(&mut self, _camera: &Camera, zoom: u8) -> Result<Vec<TileId>, MapError> {
        Ok(vec![TileId { z: zoom, x: 0, y: 0 }, TileId { z: zoom, x: 1, y: 0 }])
    }

    fn query(&mut self, _query: &Query) -> Result<Vec<Feature>, MapError> {
        self.log("query");
        Ok(Vec::new())
    }

    fn padding(&mut self) -> Result<Padding, MapError> {
        Ok(Padding::default())
    }
}

/// A suite in a temporary directory, and a manifest of it.
struct Suite {
    dir: tempfile::TempDir,
    calls: Rc<RefCell<Vec<String>>>,
}

impl Suite {
    fn new() -> Self {
        Suite { dir: tempfile::tempdir().unwrap(), calls: Rc::default() }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    /// A test whose style renders `color` with the `test` metadata
    /// members, and expected images of `expected` colors.
    fn test(&self, id: &str, color: [u8; 4], test: &str, expected: &[(&str, [u8; 4])]) {
        let dir = self.path("suite/tests").join(id);
        let style = format!(
            r#"{{"version": 8, "mock-color": {color:?}, "metadata": {{"test": {{"width": 2, "height": 2{test}}}}},
            "sources": {{"a": {{"type": "geojson", "data": "a"}}, "b": {{"type": "geojson", "data": "b"}}}}, "layers": []}}"#
        );
        write(&dir.join("style.json"), style);
        for (name, rgba) in expected {
            write(&dir.join(name), encode_png(&solid(Size::new(2, 2), *rgba)));
        }
    }

    fn manifest(&self, ignores: &str) -> PathBuf {
        write(&self.path("ignores.json"), ignores);
        let manifest = self.path("manifest.json");
        write(&manifest, r#"{"suites": ["suite"], "expectations": "expectations", "ignores": ["ignores.json"]}"#);
        if !self.path("expectations/reasons.json").exists() {
            write(&self.path("expectations/reasons.json"), "{}");
        }
        manifest
    }

    fn factory(&self) -> MapFactory {
        let calls = Rc::clone(&self.calls);
        Box::new(move |_| Ok(Box::new(MockMap { calls: Rc::clone(&calls), size: Size::default(), color: [0; 4] })))
    }

    fn run(&self, ignores: &str) -> RunResult {
        let arguments = Arguments::new(self.manifest(ignores), self.path("out"));
        run(&arguments, Some(self.factory())).unwrap()
    }
}

fn status(result: &RunResult, id: &str) -> Status {
    result.results.iter().find(|result| result.id == id).unwrap_or_else(|| panic!("{id} didn't run")).status
}

fn error<'a>(result: &'a RunResult, id: &str) -> &'a str {
    result.results.iter().find(|result| result.id == id).unwrap().error.as_deref().unwrap_or_default()
}

#[test]
fn a_manifest_lists_its_suites_tests() {
    let suite = Suite::new();
    suite.test("static/a/one", RED, "", &[("expected.png", RED)]);
    suite.test("query/b/two", RED, "", &[("expected.json", RED)]);
    write(&suite.path("suite/assets/x"), "");
    write(&suite.path("other/tests/static/c/three/style.json"), "{}");
    write(&suite.path("other/assets/y"), "");
    write(&suite.path("expectations/static/a/one/expected.png"), "");
    write(&suite.path("expectations/reasons.json"), r#"{"static/a/one": "why"}"#);
    write(&suite.path("ignores.json"), r#"{"query/b/two": "skip - a reason"}"#);
    write(&suite.path("allowed.json"), r#"{"static/a/one": {"allowed": 0.5, "reason": "why"}}"#);
    let manifest = suite.path("manifest.json");
    let write_manifest = |extra: &str| {
        write(
            &manifest,
            format!(
                r#"{{"suites": ["other", "suite"], "assets": ["shared", "suite/assets"], "expectations": "expectations", "allowed": ["allowed.json"], "ignores": ["ignores.json"]{extra}}}"#
            ),
        );
    };
    write_manifest("");

    let tests = load(&manifest).unwrap();
    let ids: Vec<&str> = tests.iter().map(|test| test.id.as_str()).collect();
    assert_eq!(ids, ["query/b/two", "static/a/one", "static/c/three"]);
    let one = &tests[1];
    assert_eq!(one.dir, suite.path("suite/tests/static/a/one"));
    assert_eq!(one.assets, [suite.path("suite/assets"), suite.path("shared")]);
    assert_eq!(
        one.expected_files(".png"),
        [suite.path("suite/tests/static/a/one/expected.png"), suite.path("expectations/static/a/one/expected.png")]
    );
    assert_eq!(one.allowed, Some(0.5));
    assert!(tests[0].skipped());
    assert_eq!(tests[2].assets, [suite.path("other/assets"), suite.path("shared"), suite.path("suite/assets")]);
    assert_eq!(tests[2].expectations, None);

    write(&suite.path("ignores.json"), r#"{"static/a/gone": "a reason"}"#);
    assert!(load(&manifest).unwrap_err().contains("static/a/gone"));
    write(&suite.path("ignores.json"), "{}");
    write(&suite.path("expectations/reasons.json"), "{}");
    assert!(load(&manifest).unwrap_err().contains("static/a/one has expected images"));
    write(&suite.path("expectations/reasons.json"), r#"{"static/a/one": " "}"#);
    assert!(load(&manifest).unwrap_err().contains("static/a/one has expected images"));
    write(&suite.path("expectations/reasons.json"), r#"{"static/a/one": "why", "static/a/gone": "why"}"#);
    assert!(load(&manifest).unwrap_err().contains("gives a reason for static/a/gone"));
    write(&suite.path("expectations/reasons.json"), r#"{"static/a/one": "why"}"#);
    write(&suite.path("other/tests/static/a/one/style.json"), "{}");
    assert!(load(&manifest).unwrap_err().contains("static/a/one is a test of two suites"));
    write_manifest(r#", "unknown": 1"#);
    assert!(load(&manifest).unwrap_err().contains("unknown field"));
    std::fs::remove_dir_all(suite.path("other")).unwrap();
    write_manifest("");
    assert!(load(&manifest).unwrap_err().contains("is missing: `mise deps install --force style-spec`"));
}

#[test]
fn options_parse_from_metadata() {
    let options = |test: serde_json::Value| parse_options(&serde_json::json!({"metadata": {"test": test}}));
    let defaults = parse_options(&serde_json::json!({})).unwrap();
    assert_eq!(defaults.size, Size::new(512, 512));
    assert_eq!((defaults.allowed, defaults.threshold), (0.00025, 0.1285));
    assert!(defaults.query.is_none());
    assert_eq!((defaults.map_mode, defaults.fade_duration), (MapMode::Static, Duration::ZERO));

    let tile = options(serde_json::json!({"mapMode": "tile", "width": 64, "pixelRatio": 2})).unwrap();
    assert_eq!((tile.map_mode, tile.size, tile.pixel_ratio), (MapMode::Tile, Size::new(512, 512), 2.0));
    let query = options(serde_json::json!({"queryGeometry": [[1, 2], [3, 4]], "queryOptions": {"layers": ["a"]}}));
    let query = query.unwrap().query.unwrap();
    assert_eq!(query.layers.as_deref(), Some(&["a".to_owned()][..]));
    // A timed wait or a fade duration runs the test on the continuous map's
    // clock.
    let timed = options(serde_json::json!({"operations": [["wait", 100]]})).unwrap();
    assert_eq!((timed.map_mode, timed.fade_duration), (MapMode::Continuous, Duration::ZERO));
    let fading = options(serde_json::json!({"fadeDuration": 100, "operations": [["idle"]]})).unwrap();
    assert_eq!((fading.map_mode, fading.fade_duration), (MapMode::Continuous, Duration::from_millis(100)));
    // GL JS's map fades nothing until an `idle` lets it go idle.
    let busy = options(serde_json::json!({"fadeDuration": 100})).unwrap();
    assert_eq!((busy.map_mode, busy.fade_duration), (MapMode::Continuous, Duration::ZERO));
    let later = options(serde_json::json!({"fadeDuration": 100, "operations": [["wait", 100], ["idle"]]}));
    assert!(later.unwrap_err().starts_with("Unsupported"));
    assert!(options(serde_json::json!({"fadeDuration": -1})).unwrap_err().contains("fadeDuration"));
    let report = options(serde_json::json!({"width": 64, "pixelRatio": 2, "reportHeight": 16, "maxZoom": 3})).unwrap();
    assert_eq!((report.report_size, report.max_zoom), (Some(Size::new(128, 16)), Some(3.0)));
    let fractional = options(serde_json::json!({"width": 90, "pixelRatio": 1.3, "reportHeight": 1})).unwrap();
    assert_eq!(fractional.report_size, Some(Size::new(117, 1)));
    assert!(options(serde_json::json!({"width": "wide"})).unwrap_err().starts_with("Invalid metadata.test"));
    assert!(options(serde_json::json!({"mapMode": "moving"})).is_err());
}

#[test]
fn operations_parse() {
    let parse = |json: serde_json::Value| parse_operations(json.as_array().unwrap());
    let operations = parse(serde_json::json!([
        ["wait"],
        ["idle"],
        ["wait", 80],
        ["sleep", "250"],
        ["setZoom", 3],
        ["setCenter", [10, 20]],
        ["removeFeatureState", {"source": "a"}],
        ["setFeatureState", {"source": "a", "sourceLayer": "b", "id": 7}, {"hover": true}],
        ["setTerrain"],
        ["setTileLodMode", "distance"],
        ["setVerticalFieldOfView", 90]
    ]))
    .unwrap();
    assert_eq!(operations[0], Operation::Wait(None));
    assert_eq!(operations[1], Operation::Idle);
    assert_eq!(operations[2], Operation::Wait(Some(Duration::from_millis(80))));
    let operations = &operations[1..];
    assert_eq!(operations[2], Operation::Sleep(Duration::from_millis(250)));
    assert_eq!(operations[3], Operation::Camera(Camera { zoom: Some(3.0), ..Camera::default() }));
    let Operation::Camera(Camera { center: Some(center), .. }) = &operations[4] else { panic!() };
    assert_eq!((center.longitude(), center.latitude()), (10.0, 20.0));
    let all = FeatureSelector { source: "a".to_owned(), source_layer: None, id: None };
    assert_eq!(operations[5], Operation::RemoveFeatureState { feature: all, key: None });
    let Operation::SetFeatureState { feature, .. } = &operations[6] else { panic!() };
    assert_eq!((feature.source_layer.as_deref(), feature.id.as_deref()), (Some("b"), Some("7")));
    assert_eq!(operations[7], Operation::SetTerrain(serde_json::Value::Null));
    assert_eq!(operations[9], Operation::Camera(Camera { fov: Some(90.0), ..Camera::default() }));

    assert_eq!(parse(serde_json::json!([["frobnicate"]])).unwrap_err(), "Unsupported operation: frobnicate");

    let padding = serde_json::json!({"top": 1, "left": 2, "bottom": 3, "right": 4});
    let operations = parse(serde_json::json!([["setPadding", padding], ["easeTo", {"padding": padding, "zoom": 2}]]));
    let padding = Some(Padding { top: 1.0, left: 2.0, bottom: 3.0, right: 4.0 });
    assert_eq!(
        operations.unwrap(),
        [
            Operation::Camera(Camera { padding, ..Camera::default() }),
            Operation::EaseTo {
                camera: Camera { zoom: Some(2.0), padding, ..Camera::default() },
                duration: Duration::from_millis(500)
            },
        ]
    );
    assert!(parse(serde_json::json!([["setPadding", {"top": 1}]])).unwrap_err().contains("no left"));
    assert!(parse(serde_json::json!([["sleep", 1e300]])).unwrap_err().starts_with("sleep takes"));
    assert!(parse(serde_json::json!([["sleep", -1]])).unwrap_err().starts_with("sleep takes"));
    assert_eq!(parse(serde_json::json!([["setZoom"]])).unwrap_err(), "setZoom needs an argument 1");
    assert_eq!(
        parse(serde_json::json!([["setZoom", "3"]])).unwrap_err(),
        "setZoom's argument 1 is a number, not \"3\""
    );
    assert!(parse(serde_json::json!([{"wait": true}])).unwrap_err().starts_with("An operation is an array"));
}

#[test]
fn tests_pass_fail_and_error() {
    let suite = Suite::new();
    suite.test("static/passes", RED, "", &[("expected.png", RED)]);
    suite.test("static/fails", RED, "", &[("expected.png", BLUE)]);
    suite.test("static/matches-another", BLUE, "", &[("expected.png", RED), ("expected-other.png", BLUE)]);
    suite.test("static/render-fails", [1, 2, 3, 4], "", &[("expected.png", RED)]);
    suite.test("static/no-expected", RED, "", &[]);
    suite.test("static/ignored", RED, "", &[("expected.png", BLUE)]);
    suite.test("static/stale-ignore", RED, "", &[("expected.png", RED)]);
    suite.test("static/skipped", RED, "", &[("expected.png", BLUE)]);
    suite.test("static/overridden", RED, "", &[("expected.png", BLUE)]);
    write(&suite.path("expectations/static/overridden/expected.png"), encode_png(&solid(Size::new(2, 2), RED)));
    suite.test("static/stale-override", RED, "", &[("expected.png", RED)]);
    write(&suite.path("expectations/static/stale-override/expected.png"), encode_png(&solid(Size::new(2, 2), RED)));
    write(&suite.path("expectations/reasons.json"), r#"{"static/overridden": "why", "static/stale-override": "why"}"#);
    let result = suite.run(
        r#"{"static/ignored": "a reason", "static/stale-ignore": "a reason", "static/skipped": "skip - a reason"}"#,
    );

    assert_eq!(status(&result, "static/passes"), Status::Passed);
    assert_eq!(status(&result, "static/fails"), Status::Failed);
    assert_eq!(status(&result, "static/matches-another"), Status::Passed);
    assert_eq!(status(&result, "static/render-fails"), Status::Errored);
    assert_eq!(error(&result, "static/render-fails"), "Rendering failed: mock render failure");
    assert_eq!(error(&result, "static/no-expected"), "The test has no expected image");
    assert_eq!(status(&result, "static/overridden"), Status::Passed);
    let unneeded = |id: &str| result.results.iter().find(|result| result.id == id).unwrap().unneeded_expectations;
    assert!(!unneeded("static/overridden"));
    assert!(unneeded("static/stale-override"));
    assert_eq!(result.statistics.unneeded_expectations, 1);
    assert!(!result.results.iter().any(|result| result.id == "static/skipped"));
    assert_eq!((result.statistics.passed, result.statistics.failed, result.statistics.errored), (4, 1, 2),);
    assert_eq!((result.statistics.ignored, result.statistics.ignored_passed), (1, 1));
    assert!(!result.passed());

    let out = suite.path("out");
    let report = std::fs::read_to_string(out.join("manifest.html")).unwrap();
    assert!(report.contains("static/fails") && !report.contains("static/ignored"));
    assert!(report.contains(r#"<img width="2" height="2" src="data:image/png;base64,"#));
    assert!(report.contains(r#"data-alt-src="data:image/png;base64,"#));
    for file in ["actual.png", "expected.png", "diff.png"] {
        assert!(out.join("static/fails").join(file).is_file(), "{file}");
    }
    assert!(!out.join("static/passes").exists());
    assert!(out.join("static/no-expected/actual.png").is_file());
    let json: Vec<crate::report::TestResult> =
        serde_json::from_slice(&std::fs::read(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(json, result.results);
}

#[test]
fn operations_run_in_order_from_the_styles_camera() {
    let suite = Suite::new();
    let operations = r#", "operations": [["setPaintProperty", "background", "background-color", "white"], ["wait"]]"#;
    suite.test("runtime/white", RED, operations, &[("expected.png", WHITE)]);
    let invalid = r#", "operations": [["setPaintProperty", "background", "background-color", 5]]"#;
    suite.test("runtime/invalid-value", RED, invalid, &[("expected.png", RED)]);
    let missing = r#", "operations": [["setPaintProperty", "missing", "background-color", "white"]]"#;
    suite.test("runtime/missing-layer", RED, missing, &[("expected.png", RED)]);
    suite.test("runtime/unknown", RED, r#", "operations": [["frobnicate"]]"#, &[("expected.png", RED)]);
    let result = suite.run("{}");

    assert_eq!(status(&result, "runtime/white"), Status::Passed);
    assert_eq!(status(&result, "runtime/invalid-value"), Status::Passed);
    assert_eq!(error(&result, "runtime/missing-layer"), "Layer not found: missing");
    assert_eq!(error(&result, "runtime/unknown"), "Unsupported operation: frobnicate");
    let white = ["reset", "camera Some(1.0)", "set background background-color \"white\"", "Wait(None)", "render"];
    assert!(suite.calls.borrow().windows(white.len()).any(|calls| calls == white), "{:?}", suite.calls.borrow());
}

#[test]
fn source_replace_renders_with_the_sources_swapped() {
    let suite = Suite::new();
    let replace = r#", "source-replace": [{"replace": "a", "with": "b"}]"#;
    suite.test("static/replace", RED, replace, &[("expected.png", RED)]);
    let result = suite.run("{}");
    assert_eq!(status(&result, "static/replace"), Status::Passed);
    assert_eq!(suite.calls.borrow().iter().filter(|call| *call == "reset").count(), 2);
}

#[test]
fn tile_mode_puts_the_tiles_together() {
    let suite = Suite::new();
    suite.test("static/tiles", RED, r#", "mapMode": "tile""#, &[]);
    let image = solid(Size::new(1024, 512), RED);
    write(&suite.path("suite/tests/static/tiles/expected.png"), encode_png(&image));
    let result = suite.run("{}");
    assert_eq!(status(&result, "static/tiles"), Status::Passed, "{}", error(&result, "static/tiles"));
    assert_eq!(suite.calls.borrow().iter().filter(|call| *call == "render").count(), 2);
}

#[test]
fn query_tests_compare_features() {
    let suite = Suite::new();
    let query = r#", "queryGeometry": [1, 1]"#;
    suite.test("query/empty", RED, query, &[]);
    write(&suite.path("suite/tests/query/empty/expected.json"), "[]");
    suite.test("query/one", RED, query, &[]);
    write(&suite.path("suite/tests/query/one/expected.json"), r#"[{"type": "Feature"}]"#);
    let result = suite.run("{}");
    assert_eq!(status(&result, "query/empty"), Status::Passed);
    assert_eq!(status(&result, "query/one"), Status::Failed);
    assert!(!suite.path("out/query/empty").exists());
    assert!(suite.path("out/query/one/actual.json").is_file());
    assert!(
        result.results.iter().find(|r| r.id == "query/one").unwrap().query_diff.as_ref().unwrap().contains("Feature")
    );
}

#[test]
fn a_self_check_passes_only_when_every_test_does() {
    let suite = Suite::new();
    suite.test("static/a", RED, "", &[("expected.png", RED)]);
    suite.test("static/b", RED, r#", "queryGeometry": [1, 1]"#, &[]);
    write(&suite.path("suite/tests/static/b/expected.json"), "[]");
    let mut arguments = Arguments::new(suite.manifest(r#"{"static/a": "a reason"}"#), suite.path("out"));
    arguments.self_check = true;
    let result = run(&arguments, None).unwrap();
    assert!(result.passed());
    assert!(suite.calls.borrow().is_empty());

    suite.test("static/c", RED, r#", "operations": [["frobnicate"]]"#, &[("expected.png", RED)]);
    assert!(!run(&arguments, None).unwrap().passed());
}

#[test]
fn arguments_parse() {
    let parse = |args: &[&str]| parse_arguments(args.iter().copied());
    let Ok(Command::Run(arguments)) =
        parse(&["--manifest", "m.json", "--output=out", "--filter", "^a/", "--jobs", "4", "--timeout", "0"])
    else {
        panic!()
    };
    assert_eq!(arguments.manifest, PathBuf::from("m.json"));
    assert_eq!(arguments.output, PathBuf::from("out"));
    assert_eq!((arguments.filter.as_deref(), arguments.jobs, arguments.timeout), (Some("^a/"), 4, None));
    assert_eq!(parse(&["-h"]), Ok(Command::Help));
    assert_eq!(parse(&["--output", "out"]), Err("--manifest is required".to_owned()));
    assert_eq!(parse(&["--jobs"]), Err("--jobs needs a value".to_owned()));
    assert_eq!(parse(&["--frobnicate"]), Err("unknown option \"--frobnicate\"".to_owned()));
    assert!(parse(&["--manifest", "m", "--output", "o", "--timeout", "1e300"]).is_err());
}
