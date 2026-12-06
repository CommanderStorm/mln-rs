use std::any::Any;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::Duration;

use mln_engine::image::{decode_image, encode_png};
use mln_style::bitmap::PremultipliedImage;
use mln_style::geometry::Point;
use mln_style::size::Size;
use regex::Regex;

use crate::cli::Arguments;
use crate::compare::{compare_image, features_json, json_diff, json_equal};
use crate::jobs;
use crate::manifest::{self, TestCase};
use crate::operations::{Camera, Operation};
use crate::options::{MapMode, TestOptions, parse_options};
use crate::report::{Statistics, Status, TestResult, write_report};
use crate::test_map::{MapConfig, MapError, MapFactory, TestMap, TileId};
use crate::watchdog::{TestTimedOut, Watchdog};

/// What a run left: a result for each test that ran, in id order.
#[derive(Debug)]
pub struct RunResult {
    pub results: Vec<TestResult>,
    pub statistics: Statistics,
    self_check: bool,
}

impl RunResult {
    /// Whether the run succeeded: every test passed or failed as expected,
    /// or in a self-check, every test passed.
    #[must_use]
    pub fn passed(&self) -> bool {
        if self.self_check {
            self.statistics.total() > 0
                && self.statistics.total() == self.statistics.passed + self.statistics.ignored_passed
        } else {
            !self.results.iter().any(TestResult::unexpected)
        }
    }
}

/// Runs the tests of `arguments`' manifest, prints each test's result and a
/// summary, and writes the HTML report to the output directory. `factory`
/// creates the maps; without one, only a self-check can pass.
///
/// # Errors
///
/// When the manifest doesn't load or the filter isn't a regex.
pub fn run(arguments: &Arguments, factory: Option<MapFactory>) -> Result<RunResult, String> {
    let filter = arguments.filter.as_deref().map(Regex::new).transpose().map_err(|e| format!("--filter: {e}"))?;
    let mut tests = manifest::load(&arguments.manifest)?;
    tests.retain(|test| filter.as_ref().is_none_or(|filter| filter.is_match(&test.id)));
    tests.retain(|test| {
        if test.skipped() {
            println!("* skipped {} ({})", test.id, test.ignored.as_deref().unwrap_or_default());
        }
        !test.skipped()
    });

    let jobs = jobs::job_count(arguments.jobs, tests.len());
    let results = if jobs > 1 {
        jobs::run_jobs(arguments, &tests, jobs)
    } else {
        let runner = Runner::new(arguments, factory);
        tests
            .iter()
            .map(|test| {
                let result = runner.run(test);
                println!("{}", result.line());
                result
            })
            .collect()
    };

    let statistics = Statistics::of(&results);
    let name = arguments.manifest.file_stem().map_or("report".into(), |stem| stem.to_string_lossy());
    let report = arguments.output.join(format!("{name}.html"));
    if let Err(e) = write_report(&report, &results, &arguments.output) {
        tracing::error!(path = %report.display(), error = %e, "Failed to write the report");
    }
    let json = report.with_extension("json");
    if let Err(e) = std::fs::write(&json, serde_json::to_vec_pretty(&results).expect("results serialize")) {
        tracing::error!(path = %json.display(), error = %e, "Failed to write the results");
    }
    print!("{}", statistics.summary());
    println!("Results at: {}", std::fs::canonicalize(&report).unwrap_or(report).display());
    Ok(RunResult { results, statistics, self_check: arguments.self_check })
}

/// Runs tests one at a time, each on a map of its own.
pub(crate) struct Runner {
    factory: Option<MapFactory>,
    output: PathBuf,
    timeout: Option<Duration>,
    tile_worker_codec: usize,
    self_check: bool,
}

/// What a test rendered: its image, and a query test's features as JSON.
struct Outcome {
    image: Option<PremultipliedImage>,
    features: Option<serde_json::Value>,
}

impl Runner {
    pub(crate) fn new(arguments: &Arguments, factory: Option<MapFactory>) -> Self {
        // The expected images are of `en-US` where a style names no locale.
        mln_style::expression::set_default_locale("en-US").expect("the default locale");
        Runner {
            factory,
            output: arguments.output.clone(),
            timeout: arguments.timeout,
            tile_worker_codec: arguments.tile_worker_codec,
            self_check: arguments.self_check,
        }
    }

    /// Runs `test`, writes a non-passing test's actual, expected and diff
    /// images or JSON to its directory of the output, and returns how it
    /// ended.
    pub(crate) fn run(&self, test: &TestCase) -> TestResult {
        let _deadline = self.timeout.map(|limit| Watchdog::new(limit).arm());
        self.try_run(test).unwrap_or_else(|error| TestResult::errored(&test.id, test.ignored.clone(), error))
    }

    fn try_run(&self, test: &TestCase) -> Result<TestResult, String> {
        let file = test.dir.join("style.json");
        let text = std::fs::read_to_string(&file).map_err(|e| format!("Failed to read {}: {e}", file.display()))?;
        let mut style: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("Failed to parse {}: {e}", file.display()))?;
        let options = parse_options(&style)?;
        let text = if options.tile_boundaries || options.collision_boxes {
            crate::overlays::add(&mut style, options.tile_boundaries, options.collision_boxes);
            style.to_string()
        } else {
            text
        };
        let outcome = self.render(test, &options, &text)?;
        let mut result = self.check(test, &options, outcome)?;
        // The test passes only if it renders the same with each pair of its
        // sources swapped.
        for (a, b) in &options.source_replace {
            if result.status != Status::Passed {
                break;
            }
            let Some(sources) = style.get_mut("sources").and_then(serde_json::Value::as_object_mut) else { break };
            let (Some(first), Some(second)) = (sources.get(a).cloned(), sources.get(b).cloned()) else { continue };
            sources.insert(a.clone(), second);
            sources.insert(b.clone(), first);
            let outcome = self.render(test, &options, &style.to_string())?;
            let unneeded = result.unneeded_expectations;
            result = self.check(test, &options, outcome)?;
            // Unneeded only if no render needs them.
            result.unneeded_expectations &= unneeded;
            let sources = style["sources"].as_object_mut().expect("checked above");
            let (first, second) = (sources[b].clone(), sources[a].clone());
            sources.insert(a.clone(), first);
            sources.insert(b.clone(), second);
        }
        Ok(result)
    }

    /// Renders `style` with a new map, and queries it for a query test.
    fn render(&self, test: &TestCase, options: &TestOptions, style: &str) -> Result<Outcome, String> {
        if self.self_check {
            return self_check_outcome(test, options);
        }
        let factory = self.factory.as_ref().ok_or("The runner has no map")?;
        let config = MapConfig {
            map_mode: options.map_mode,
            fade_duration: options.fade_duration,
            size: options.size,
            pixel_ratio: options.pixel_ratio,
            cross_source_collisions: options.cross_source_collisions,
            terrain_skirt_length: options.terrain_skirt_length,
            max_pitch: options.max_pitch,
            max_zoom: options.max_zoom,
            assets: test.assets.clone(),
            tile_worker_codec: self.tile_worker_codec,
        };
        let mut map = catch_unwind(AssertUnwindSafe(|| factory(&config)))
            .map_err(|panic| panic_message("Creating the map panicked", &*panic))?
            .map_err(|e| format!("Failed to create the map: {e}"))?;
        match catch_unwind(AssertUnwindSafe(|| drive(&mut *map, options, style))) {
            Ok(outcome) => outcome,
            Err(panic) => {
                if panic.downcast_ref::<TestTimedOut>().is_some() {
                    // The map that a panic left must not end the run.
                    let _ = catch_unwind(AssertUnwindSafe(|| map.dump_debug_logs()));
                }
                Err(panic_message("Rendering panicked", &*panic))
            }
        }
    }

    /// Compares what the test rendered with its expectations.
    fn check(&self, test: &TestCase, options: &TestOptions, outcome: Outcome) -> Result<TestResult, String> {
        let mut result = TestResult {
            id: test.id.clone(),
            status: Status::Passed,
            ignored: test.ignored.clone(),
            error: None,
            difference: None,
            image_size: None,
            query_diff: None,
            unneeded_expectations: false,
        };
        let output = self.output.join(&test.id);
        let write = |file: &str, data: &[u8]| {
            let path = output.join(file);
            std::fs::create_dir_all(&output)
                .and_then(|()| std::fs::write(&path, data))
                .map_err(|e| format!("Failed to write {}: {e}", path.display()))
        };
        if let Some(image) = &outcome.image {
            // In logical pixels, as the report shows it.
            let logical = |physical: u32| ((physical as f32 / options.pixel_ratio).round() as u32).max(1);
            result.image_size = Some((logical(image.size.width), logical(image.size.height)));
        }
        if let Some(actual) = outcome.features {
            let write_actual = || -> Result<(), String> {
                if let Some(image) = &outcome.image {
                    write("actual.png", &encode_png(image))?;
                }
                write("actual.json", serde_json::to_string_pretty(&actual).expect("JSON serializes").as_bytes())
            };
            let files = test.expected_files(".json");
            let Some(first) = files.first() else {
                let _ = write_actual();
                return Err("The test has no expected result".to_owned());
            };
            let mut expected = Vec::new();
            for file in &files {
                let text = match std::fs::read(file) {
                    Ok(text) => text,
                    Err(e) => {
                        let _ = write_actual();
                        return Err(format!("Failed to read {}: {e}", file.display()));
                    }
                };
                match serde_json::from_slice(&text) {
                    Ok(value) => expected.push(value),
                    Err(e) => {
                        let _ = write_actual();
                        return Err(format!("Failed to parse {}: {e}", first.display()));
                    }
                }
            }
            if !expected.iter().any(|expected| json_equal(&actual, expected)) {
                result.status = Status::Failed;
                write_actual()?;
                result.query_diff = Some(json_diff(&actual, &expected[0]));
            }
        } else if let Some(image) = &outcome.image {
            let allowed = test.allowed.unwrap_or(options.allowed);
            let compared = match compare_image(image, &test.expected_files(".png"), options.threshold) {
                Ok(compared) => compared,
                Err(error) => {
                    let _ = write("actual.png", &encode_png(image));
                    return Err(error);
                }
            };
            result.difference = Some(compared.difference);
            if compared.difference > allowed {
                result.status = Status::Failed;
                write("actual.png", &encode_png(image))?;
                write("expected.png", &compared.expected)?;
                write("diff.png", &encode_png(&compared.diff))?;
            } else if test.expectations.is_some() && !self.self_check {
                // An expectation the test's own images match as well is
                // stale.
                let own = test.own_expected_files(".png");
                result.unneeded_expectations =
                    !own.is_empty() && compare_image(image, &own, options.threshold)?.difference <= allowed;
            }
        }
        Ok(result)
    }
}

/// A self-check's stand-in for a render: the test's first expected image or
/// result.
fn self_check_outcome(test: &TestCase, options: &TestOptions) -> Result<Outcome, String> {
    if options.query.is_some() {
        let file = test.expected_files(".json").into_iter().next().ok_or("The test has no expected result")?;
        let text = std::fs::read(&file).map_err(|e| format!("Failed to read {}: {e}", file.display()))?;
        let features = serde_json::from_slice(&text).map_err(|e| format!("Failed to parse {}: {e}", file.display()))?;
        return Ok(Outcome { image: None, features: Some(features) });
    }
    let file = test.expected_files(".png").into_iter().next().ok_or("The test has no expected image")?;
    let png = std::fs::read(&file).map_err(|e| format!("Failed to read {}: {e}", file.display()))?;
    let image = decode_image(&png).map_err(|e| format!("Failed to decode {}: {e}", file.display()))?;
    Ok(Outcome { image: Some(image), features: None })
}

/// Loads `style` on `map`, runs the test's operations from the style's
/// camera, and renders, or in tile mode, renders each tile of the camera's
/// view.
fn drive(map: &mut dyn TestMap, options: &TestOptions, style: &str) -> Result<Outcome, String> {
    map.reset(options, style).map_err(|e| e.to_string())?;
    if options.map_mode == MapMode::Tile {
        return Ok(Outcome { image: Some(render_tiles(map, options, style)?), features: None });
    }
    let camera = map.default_camera().map_err(|e| e.to_string())?;
    map.apply(&Operation::Camera(camera)).map_err(|e| e.to_string())?;
    if options.map_mode == MapMode::Continuous {
        // A continuous map shows the style before the operations change it,
        // as GL JS's harness waits for its map's first frame: what they
        // change transitions from it.
        map.apply(&Operation::Wait(None)).map_err(|e| format!("Rendering failed: {e}"))?;
    }
    run_operations(map, &options.operations)?;
    let mut image = map.render().map_err(|e| format!("Rendering failed: {e}"))?;
    if options.show_padding {
        let padding = map.padding().map_err(|e| e.to_string())?;
        crate::padding::draw(&mut image, f64::from(options.pixel_ratio), padding);
    }
    let image = report(image, options)?;
    let features = match &options.query {
        Some(query) => Some(features_json(&map.query(query).map_err(|e| e.to_string())?)),
        None => None,
    };
    Ok(Outcome { image: Some(image), features })
}

/// The part of `image` that the test expects: its bottom-left corner of
/// `report_size`, as GL JS's harness reads the canvas's pixels, if the test
/// gives one.
fn report(image: PremultipliedImage, options: &TestOptions) -> Result<PremultipliedImage, String> {
    let Some(size) = options.report_size else { return Ok(image) };
    if size.width > image.size.width || size.height > image.size.height {
        return Err(format!(
            "The report, {}x{}, is larger than the render, {}x{}",
            size.width, size.height, image.size.width, image.size.height
        ));
    }
    let mut report = PremultipliedImage::new(size);
    let from = Point::new(0, image.size.height.saturating_sub(size.height));
    PremultipliedImage::copy(&image, &mut report, from, Point::new(0, 0), size)
        .map_err(|e| format!("Failed to cut the report out of the render: {e:?}"))?;
    Ok(report)
}

fn run_operations(map: &mut dyn TestMap, operations: &[Operation]) -> Result<(), String> {
    for operation in operations {
        match map.apply(operation) {
            Ok(()) => {}
            Err(MapError::Invalid(_)) if operation.ignores_invalid_value() => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// The images of the tiles that cover the style camera's view at its zoom,
/// each rendered on its own with the camera at its center, put together.
fn render_tiles(map: &mut dyn TestMap, options: &TestOptions, style: &str) -> Result<PremultipliedImage, String> {
    let camera = map.default_camera().map_err(|e| e.to_string())?;
    let zoom = camera.zoom.unwrap_or(0.0) as u8;
    let tiles = map.tile_cover(&camera, zoom).map_err(|e| e.to_string())?;
    let columns: BTreeSet<u32> = tiles.iter().map(|tile| tile.x).collect();
    let rows: BTreeSet<u32> = tiles.iter().map(|tile| tile.y).collect();
    let tile_size = (mln_style::constants::TILE_SIZE_D * f64::from(options.pixel_ratio)) as u32;
    let offset = |set: &BTreeSet<u32>, value: u32| {
        set.iter().position(|&v| v == value).expect("in the cover") as u32 * tile_size
    };
    let mut image = PremultipliedImage::new(Size::new(columns.len() as u32 * tile_size, rows.len() as u32 * tile_size));
    for tile in &tiles {
        map.reset(options, style).map_err(|e| e.to_string())?;
        let center = Camera { center: Some(tile_center(tile)), ..camera.clone() };
        map.apply(&Operation::Camera(center)).map_err(|e| e.to_string())?;
        run_operations(map, &options.operations)?;
        let rendered =
            map.render().map_err(|e| format!("Rendering tile {}/{}/{} failed: {e}", tile.z, tile.x, tile.y))?;
        let at = Point::new(offset(&columns, tile.x), offset(&rows, tile.y));
        PremultipliedImage::copy(&rendered, &mut image, Point::new(0, 0), at, rendered.size)
            .map_err(|e| format!("Failed to copy tile {}/{}/{}: {e:?}", tile.z, tile.x, tile.y))?;
    }
    Ok(image)
}

fn tile_center(tile: &TileId) -> mln_style::geo::LatLng {
    let center = Point::new(
        (f64::from(tile.x) + 0.5) * mln_style::constants::TILE_SIZE_D,
        (f64::from(tile.y) + 0.5) * mln_style::constants::TILE_SIZE_D,
    );
    let scale = f64::from(1u32 << tile.z);
    mln_engine::geo::projection::Projection::unproject(&center, scale, mln_style::geo::WrapMode::Unwrapped)
        .expect("a tile's center is a valid coordinate")
}

/// The error of a test that panicked: a timeout's message, or
/// `"<what>: <panic message>"`.
fn panic_message(what: &str, panic: &(dyn Any + Send)) -> String {
    if let Some(timed_out) = panic.downcast_ref::<TestTimedOut>() {
        return timed_out.message();
    }
    let message = panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned());
    format!("{what}: {message}")
}
