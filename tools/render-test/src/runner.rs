// C++ `TestRunner::Impl` holds the `HeadlessFrontend`,
// `FileSource` and `Map` of one map configuration, and the operations reach
// them through `TestContext::getFrontend()` / `getMap()`. Here that is the
// `TestRunnerImpl` trait: map.rs implements it over an `mln_runtime` map and
// its offscreen render session, the tests over a mock map, and
// `--self-check` replaces rendering with the test's expected image.

use std::fmt::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::Duration;

use geometry::Point;
use mln_engine::image::{decode_image, encode_png};
use mln_engine::tile::feature::Feature;
use mln_style::bitmap::PremultipliedImage;
use mln_style::feature::Value;
use mln_style::geo::LatLng;
use mln_style::hash::HashMap;
use mln_style::size::Size;

use crate::file_source::ProxyFileSource;
use crate::filesystem;
use crate::log::{self, Event};
use crate::manifest_parser::Manifest;
use crate::metadata::{
    GfxProbe, MapMode, MemoryProbe, NetworkProbe, RenderedQueryOptions, ScreenBox, TestMetadata, check_value,
};
use crate::parser::test_operation_names::{GFX_PROBE_OP, MEMORY_PROBE_OP, NETWORK_PROBE_OP};
use crate::parser::{
    TileLodMode, parse_test_operations, read_expected_image_entries, read_expected_json_entries,
    read_expected_metric_entries, read_expected_metrics, read_json, to_json_features, to_json_value,
    unsupported_operation_entry,
};
use crate::test_runner_common::{deep_equal, tokenize};

/// The camera fields the operations set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraOptions {
    pub(crate) center: Option<LatLng>,
    pub(crate) center_altitude: Option<f64>,
    pub(crate) zoom: Option<f64>,
    pub(crate) bearing: Option<f64>,
    pub(crate) pitch: Option<f64>,
    pub(crate) roll: Option<f64>,
}

/// How a `TestRunnerImpl` call can fail, standing in for the C++ return
/// values (`nullptr` layer, `optional<Error>` conversions, failed resource
/// requests) and for calls an implementation doesn't support.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapError {
    /// The style has no layer with the id.
    LayerNotFound,
    /// A style conversion failed; the message is `conversion::Error::message`.
    Conversion(String),
    /// A resource request returned no data.
    LoadFailed,
    /// The implementation doesn't support the named call. The test errors.
    Unsupported(String),
    /// A C++ exception the runner does not catch (the C++ runner would
    /// terminate); the port errors the test with its message.
    Exception(String),
}

fn unsupported<T>(what: &str) -> Result<T, MapError> {
    Err(MapError::Unsupported(what.to_string()))
}

/// The resource options the runner sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResourceOptions {
    pub(crate) cache_path: String,
    /// Port-only: the directory of files that load as `local://` resources
    /// the cache lacks (`manifest_parser`'s `asset_path`), or empty.
    pub(crate) asset_path: String,
    /// Port-only: the test is in the suite whose assets those are, so the
    /// directories `asset_path` holds load only from it.
    pub(crate) assets_only: bool,
}

/// Whether the test whose style is at `style_path` is in the suite that holds
/// `asset_path`: under its parent directory. An `asset_path` without one, a
/// bare directory name, has no suite.
pub(crate) fn in_assets_suite(style_path: &str, asset_path: &str) -> bool {
    std::path::Path::new(asset_path)
        .parent()
        .filter(|suite| !suite.as_os_str().is_empty())
        .is_some_and(|suite| std::path::Path::new(style_path).starts_with(suite))
}

/// A file source, and a map with its render session, for one map mode, pixel ratio and
/// cross-source collision setting, seen through the calls the runner and the
/// operations make. The provided methods return `MapError::Unsupported`;
/// implementations override what they support.
pub trait TestRunnerImpl {
    /// Prepares the map for a test: clears the renderer's data, sets the
    /// session's and the map's size, the map's projection mode (axonometric,
    /// x and y skew) from `metadata`, and loads its style.
    fn reset_context(&mut self, metadata: &TestMetadata) -> Result<(), MapError>;

    fn jump_to_default_camera(&mut self) -> Result<(), MapError>;

    /// A still image of the map; `Err` carries why it failed.
    fn render(&mut self) -> Result<PremultipliedImage, String>;

    /// Port-only: `map.dumpDebugLogs()` and the renderer's, for a test that
    /// timed out (watchdog.rs): which tiles never loaded or completed.
    fn dump_debug_logs(&mut self) {}

    fn jump_to(&mut self, _camera: &CameraOptions) -> Result<(), MapError> {
        unsupported("Map::jumpTo")
    }
    fn load_style_json(&mut self, _json: &str) -> Result<(), MapError> {
        unsupported("Style::loadJSON (setStyle operation)")
    }
    fn load_style_url(&mut self, _url: &str) -> Result<(), MapError> {
        unsupported("Style::loadURL")
    }
    /// Request `"mapbox://render-tests/" + image_path` from the file source,
    /// `decodeImage` it and `style.addImage(std::make_unique<style::Image>(
    /// name, image, pixel_ratio, sdf))`. `LoadFailed` when the request
    /// returned no data.
    fn add_image(&mut self, _name: &str, _image_path: &str, _pixel_ratio: f32, _sdf: bool) -> Result<(), MapError> {
        unsupported("Style::addImage + render-test file source")
    }
    fn remove_image(&mut self, _name: &str) -> Result<(), MapError> {
        unsupported("Style::removeImage")
    }
    /// Converts `filter` (`Conversion` on failure, checked first) and sets it
    /// on `layer` (`LayerNotFound` if there is none).
    fn set_layer_filter(&mut self, _layer: &str, _filter: &serde_json::Value) -> Result<(), MapError> {
        unsupported("Layer::setFilter")
    }
    /// Sets the zoom range of `layer`.
    fn set_layer_zoom_range(&mut self, _layer: &str, _min: f32, _max: f32) -> Result<(), MapError> {
        unsupported("Layer::setMinZoom/setMaxZoom")
    }
    /// Parses a layer from `json` and adds it to the style.
    fn add_layer(&mut self, _json: &str) -> Result<(), MapError> {
        unsupported("Style::addLayer")
    }
    fn remove_layer(&mut self, _id: &str) -> Result<bool, MapError> {
        unsupported("Style::removeLayer")
    }
    /// Parses a source with id `id` from `json` and adds it to the style.
    fn add_source(&mut self, _id: &str, _json: &str) -> Result<(), MapError> {
        unsupported("Style::addSource")
    }
    /// conformance: `convert<style::Light>(json)` then `style.setLight`
    /// (a conversion error is `MapError::Conversion`).
    fn set_light(&mut self, _json: &str) -> Result<(), MapError> {
        unsupported("Style::setLight")
    }
    /// Port-only: sets the root `terrain` from `json`, which is `null` to
    /// remove it (a conversion error is `MapError::Conversion`).
    fn set_terrain(&mut self, _json: &str) -> Result<(), MapError> {
        unsupported("Style::setTerrain")
    }
    /// Sets whether the center of a camera at rest stands on the terrain.
    fn set_center_clamped_to_ground(&mut self, _clamped: bool) -> Result<(), MapError> {
        unsupported("Map::setCenterClampedToGround")
    }
    fn remove_source(&mut self, _id: &str) -> Result<bool, MapError> {
        unsupported("Style::removeSource")
    }
    /// Sets the property `name` of `layer` (`LayerNotFound` if there is
    /// none). The runner ignores an error from setting the property.
    fn set_layer_property(&mut self, _layer: &str, _name: &str, _value: &serde_json::Value) -> Result<(), MapError> {
        unsupported("Layer::setProperty")
    }
    /// Sets the global state property `name` to the JSON value `value`.
    fn set_global_state_property(&mut self, _name: &str, _value: &serde_json::Value) -> Result<(), MapError> {
        unsupported("Style::setGlobalStateProperty")
    }
    /// Renders a still image, as C++ does (a failure makes the operation
    /// return false), then sets the feature's state.
    fn set_feature_state(
        &mut self,
        _source_id: &str,
        _source_layer: Option<&str>,
        _feature_id: &str,
        _state: &mln_style::feature::PropertyMap,
    ) -> Result<bool, MapError> {
        unsupported("setFeatureState operation (Renderer feature state)")
    }
    /// Renders a still image, then reads the feature's state.
    fn get_feature_state(
        &mut self,
        _source_id: &str,
        _source_layer: Option<&str>,
        _feature_id: &str,
    ) -> Result<bool, MapError> {
        unsupported("getFeatureState operation (Renderer feature state)")
    }
    /// Renders a still image, then removes the feature's state.
    fn remove_feature_state(
        &mut self,
        _source_id: &str,
        _source_layer: Option<&str>,
        _feature_id: Option<&str>,
        _state_key: Option<&str>,
    ) -> Result<bool, MapError> {
        unsupported("removeFeatureState operation (Renderer feature state)")
    }
    /// The `sleep` operation: wait for `duration` while the map runs.
    fn sleep(&mut self, _duration: Duration) -> Result<(), MapError> {
        unsupported("sleep operation")
    }
    fn set_tile_lod_min_radius(&mut self, _value: f64) -> Result<(), MapError> {
        unsupported("Map::setTileLodMinRadius")
    }
    fn set_tile_lod_scale(&mut self, _value: f64) -> Result<(), MapError> {
        unsupported("Map::setTileLodScale")
    }
    fn set_tile_lod_pitch_threshold(&mut self, _value: f64) -> Result<(), MapError> {
        unsupported("Map::setTileLodPitchThreshold")
    }
    fn set_tile_lod_zoom_shift(&mut self, _value: f64) -> Result<(), MapError> {
        unsupported("Map::setTileLodZoomShift")
    }
    fn set_tile_lod_mode(&mut self, _mode: TileLodMode) -> Result<(), MapError> {
        unsupported("Map::setTileLodMode")
    }
    /// The style's default camera, for tile mode.
    fn default_camera(&mut self) -> Result<CameraOptions, MapError> {
        unsupported("Style::getDefaultCamera")
    }
    fn tile_cover_for_camera(&mut self, _camera: &CameraOptions, _zoom: u8) -> Result<Vec<TileId>, MapError> {
        unsupported("Map::latLngBoundsForCamera + util::tileCover")
    }
    /// Queries the rendered features at a query test's point or box.
    fn query_rendered_features(
        &mut self,
        _geometry: &QueryGeometry,
        _options: &RenderedQueryOptions,
    ) -> Result<Vec<Feature>, MapError> {
        unsupported("Renderer::queryRenderedFeatures")
    }
}

/// An `UnwrappedTileID` of the tile-mode cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileId {
    pub(crate) z: u8,
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) wrap: i16,
}

/// A query test's `queryGeometry`: a point or a box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QueryGeometry {
    Point(Point<f64>),
    Box(ScreenBox),
}

/// Creates the `TestRunner::Impl` for a test: the file source, and a map of
/// the test's map mode, size, pixel ratio and cross-source collisions with a
/// render session that draws it, plus the `maxPitch` bound when it is set.
pub type ImplFactory =
    Box<dyn Fn(&TestMetadata, &ResourceOptions, &ImplOptions) -> Result<Box<dyn TestRunnerImpl>, String>>;

/// Port-only: how the runner's options that C++ does not have set up a map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImplOptions {
    /// Set by `--tileWorkerCodec=<n>`: the map's tile workers are in n
    /// worker instances, reached through the worker codec (0: on the
    /// runtime's thread pool, as in C++).
    pub(crate) tile_worker_codec: usize,
}

pub(crate) struct TestContext<'a> {
    metadata: &'a mut TestMetadata,
    runner_impl: Option<&'a mut dyn TestRunnerImpl>,
    pub(crate) active_gfx_probe: GfxProbe,
    pub(crate) baseline_gfx_probe: GfxProbe,
    pub(crate) gfx_probe_active: bool,
}

impl<'a> TestContext<'a> {
    pub(crate) fn new(metadata: &'a mut TestMetadata) -> Self {
        TestContext {
            metadata,
            runner_impl: None,
            active_gfx_probe: GfxProbe::default(),
            baseline_gfx_probe: GfxProbe::default(),
            gfx_probe_active: false,
        }
    }

    /// A context whose `runnerImpl` is already set.
    #[cfg(test)]
    pub(crate) fn with_impl(metadata: &'a mut TestMetadata, runner_impl: &'a mut dyn TestRunnerImpl) -> Self {
        TestContext { runner_impl: Some(runner_impl), ..TestContext::new(metadata) }
    }

    pub(crate) fn get_metadata(&mut self) -> &mut TestMetadata {
        self.metadata
    }

    /// The map of the test. Panics if the context has none (C++ asserts
    /// `runnerImpl`).
    pub(crate) fn get_map(&mut self) -> &mut dyn TestRunnerImpl {
        &mut **self.runner_impl.as_mut().expect("runnerImpl")
    }

    /// For an uncaught C++ exception (`MapError::Exception`): errors the
    /// test instead of ending the run.
    pub(crate) fn fail_exception(&mut self, what: &str) -> bool {
        log::warning(Event::General, &format!("{}: uncaught exception: {what}", self.metadata.id));
        self.metadata.error_message = what.to_string();
        self.metadata.render_errored += 1;
        false
    }

    /// For operations the runner doesn't support: logs, records the
    /// message and errors the test, so it can never pass by skipping work.
    pub(crate) fn fail_unsupported(&mut self, what: &str) -> bool {
        let message = format!("Unsupported: {what}");
        log::warning(Event::General, &format!("{}: {message}", self.metadata.id));
        self.metadata.error_message = message;
        self.metadata.render_errored += 1;
        false
    }
}

/// An operation of a test; returns `false` to stop the test.
pub(crate) type TestOperation = Box<dyn Fn(&mut TestContext<'_>) -> bool>;
pub(crate) type TestOperations = Vec<TestOperation>;

pub(crate) struct TestRunner {
    maps: HashMap<String, Box<dyn TestRunnerImpl>>,
    manifest: Manifest,
    /// Creates the map for a test; `None` without a map implementation.
    factory: Option<ImplFactory>,
    /// `--self-check`: the "rendered" image is the test's expected image.
    self_check: bool,
    /// Where actual.png and diff.png go.
    output_path: PathBuf,
    /// The per-test wall-clock limit (watchdog.rs).
    watchdog: Option<crate::watchdog::Watchdog>,
    /// What the factory sets up the maps with.
    impl_options: ImplOptions,
}

impl TestRunner {
    #[must_use]
    pub(crate) fn new(
        manifest: Manifest,
        factory: Option<ImplFactory>,
        self_check: bool,
        output_path: PathBuf,
    ) -> Self {
        // The expected images are of `en-US` where a style names no locale.
        mln_style::expression::set_default_locale("en-US").expect("the default locale");
        TestRunner {
            maps: HashMap::default(),
            manifest,
            factory,
            self_check,
            output_path,
            watchdog: None,
            impl_options: ImplOptions::default(),
        }
    }

    /// Sets what the factory sets up the maps with from now on.
    pub(crate) fn set_impl_options(&mut self, options: ImplOptions) {
        self.impl_options = options;
    }

    /// Errors a test that runs longer than `limit` (`None`: no limit).
    pub(crate) fn set_test_timeout(&mut self, limit: Option<Duration>) {
        self.watchdog = limit.map(crate::watchdog::Watchdog::new);
    }

    pub(crate) fn reset(&mut self) {
        self.maps.clear();
    }

    fn test_output_path(&self, metadata: &TestMetadata, file: &str) -> PathBuf {
        self.output_path.join(&metadata.id).join(file)
    }

    /// Writes `data` to `file` in the test's output directory. Logs a failed
    /// write, where C++ throws an uncaught exception.
    fn write_output(&self, metadata: &TestMetadata, file: &str, data: &[u8]) {
        let path = self.test_output_path(metadata, file);
        let result = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, data));
        if let Err(e) = result {
            log::error(Event::General, &format!("Failed to write file {}: {e}", path.display()));
        }
    }

    fn check_query_test_results(
        &self,
        actual_image: &PremultipliedImage,
        features: &[Feature],
        metadata: &mut TestMetadata,
    ) {
        let expectations = metadata.paths.expectations.clone();

        metadata.actual = encode_png(actual_image);

        if actual_image.size.is_empty() {
            metadata.error_message = "Invalid size for actual image".to_string();
            metadata.render_errored += 1;
            return;
        }

        metadata.actual_json = to_json_features(features);

        if metadata.actual_json.is_empty() {
            metadata.error_message = "Invalid size for actual JSON".to_string();
            metadata.render_errored += 1;
            return;
        }

        let actual_json = metadata.actual_json.clone();
        self.write_output(metadata, "actual.json", actual_json.as_bytes());

        let mut expected_json_paths = Vec::new();
        for dir in expectations.iter().rev() {
            if filesystem::exists(dir) {
                expected_json_paths = read_expected_json_entries(dir);
                if !expected_json_paths.is_empty() {
                    break;
                }
            }
        }

        if expected_json_paths.is_empty() {
            metadata.error_message = format!("Failed to find expectations for: {}", metadata.paths.style_path);
            metadata.render_errored += 1;
            return;
        }

        for entry in &expected_json_paths {
            let Ok(expected) = read_json(entry) else {
                metadata.error_message = format!("Failed to load expected JSON {entry}");
                metadata.render_errored += 1;
                return;
            };

            let Ok(actual) = serde_json::from_str::<serde_json::Value>(&metadata.actual_json) else {
                metadata.error_message = format!("Error parsing actual JSON for: {}", metadata.paths.style_path);
                metadata.render_errored += 1;
                return;
            };

            let actual_val = Value::from(actual.clone());
            let expected_val = Value::from(expected.clone());
            let equal = deep_equal(&actual_val, &expected_val);

            metadata.difference = if equal { 0.0 } else { 1.0 };
            if equal {
                metadata.diff = b"Match".to_vec();
            } else {
                metadata.diff = simple_diff(&actual_val, &expected_val).into_bytes();
                metadata.render_failed += 1;
            }
        }
    }

    pub(crate) fn check_render_test_results(&self, actual_image: &PremultipliedImage, metadata: &mut TestMetadata) {
        let expectations = metadata.paths.expectations.clone();

        if metadata.outputs_image {
            metadata.actual = encode_png(actual_image);

            if actual_image.size.is_empty() {
                // A test that already errored, such as one whose render
                // failed, keeps its own error.
                if metadata.render_errored == 0 {
                    metadata.error_message = "Invalid size for actual image".to_string();
                    metadata.render_errored += 1;
                }
                return;
            }

            self.write_output(metadata, "actual.png", &metadata.actual);

            let mut expected_images_paths = Vec::new();
            for dir in expectations.iter().rev() {
                if filesystem::exists(dir) {
                    expected_images_paths = read_expected_image_entries(dir);
                    if !expected_images_paths.is_empty() {
                        break;
                    }
                }
            }

            if expected_images_paths.is_empty() {
                metadata.error_message = format!("Failed to find expectations for: {}", metadata.paths.style_path);
                metadata.render_errored += 1;
                return;
            }

            // A test that matches none of its expected images reports the
            // closest one, whatever order the directory lists them in.
            let mut closest: Option<(f64, Vec<u8>, PremultipliedImage)> = None;
            for entry in &expected_images_paths {
                let Ok(maybe_expected_image) = std::fs::read(entry) else {
                    metadata.error_message = format!("Failed to load expected image {entry}");
                    metadata.render_errored += 1;
                    return;
                };

                // C++ `decodeImage` throws on a corrupt image (uncaught).
                let expected_image = match decode_image(&maybe_expected_image) {
                    Ok(image) => image,
                    Err(e) => {
                        metadata.error_message = format!("Failed to decode expected image {entry}: {e}");
                        metadata.render_errored += 1;
                        return;
                    }
                };
                let width = expected_image.size.width as usize;
                let height = expected_image.size.height as usize;
                // C++ compares `width * height` pixels of the expected image's
                // size against the actual image's buffer. When the expected
                // image has more pixels than the actual one, that reads and
                // writes out of bounds (undefined behaviour); the port counts
                // every pixel as different instead.
                let len = width * height * 4;
                let mut diff_image = PremultipliedImage::new(actual_image.size);
                let pixels = if len <= actual_image.data.len() {
                    image_diff::differing_pixels(
                        &actual_image.data[..len],
                        &expected_image.data,
                        expected_image.size.width,
                        expected_image.size.height,
                        metadata.threshold,
                        Some(&mut diff_image.data[..len]),
                    ) as f64
                } else {
                    log::warning(
                        Event::General,
                        &format!(
                            "{}: expected image {}x{} is larger than the actual image {}x{}",
                            metadata.id,
                            expected_image.size.width,
                            expected_image.size.height,
                            actual_image.size.width,
                            actual_image.size.height
                        ),
                    );
                    f64::from(expected_image.size.area())
                };

                let difference = pixels / f64::from(expected_image.size.area());
                if closest.as_ref().is_none_or(|(closest, ..)| difference < *closest) {
                    closest = Some((difference, maybe_expected_image, diff_image));
                }
                if difference <= metadata.allowed {
                    break;
                }
            }

            let (difference, expected, diff_image) = closest.expect("the loop compared at least one expected image");
            metadata.difference = difference;
            metadata.expected = expected;
            metadata.diff = encode_png(&diff_image);
            self.write_output(metadata, "diff.png", &metadata.diff);

            if metadata.difference > metadata.allowed {
                metadata.render_failed += 1;
            }
        }
    }

    pub(crate) fn check_probing_results(result_metadata: &mut TestMetadata) {
        fn append(metadata: &mut TestMetadata, s: &str) {
            if metadata.error_message.is_empty() {
                metadata.error_message += s;
            } else {
                let _ = write!(metadata.error_message, "\n{s}");
            }
        }

        if result_metadata.metrics.is_empty() {
            return;
        }
        let expected_metrics = result_metadata.paths.expected_metrics.clone();

        // Check the possible paths in reverse order, so that the default path with
        // the test style will only be checked in the very end.
        let mut expected_metrics_paths = Vec::new();
        for dir in expected_metrics.iter().rev() {
            if filesystem::exists(dir) {
                expected_metrics_paths = read_expected_metric_entries(dir);
                if !expected_metrics_paths.is_empty() {
                    break;
                }
            }
        }

        // In case no metrics.json is found, skip assigning the expectedMetrics to
        // metadata, otherwise, take the first found metrics.
        if let Some(entry) = expected_metrics_paths.first() {
            let maybe_expected_metrics = read_expected_metrics(entry);
            if maybe_expected_metrics.is_empty() {
                result_metadata.error_message = format!("Failed to load expected metrics {entry}");
                result_metadata.metrics_errored += 1;
                return;
            }
            result_metadata.expected_metrics = maybe_expected_metrics;
        }

        if result_metadata.expected_metrics.is_empty() {
            result_metadata.error_message =
                format!("Failed to find metric expectations for: {}", result_metadata.paths.style_path);
            result_metadata.metrics_errored += 1;
            return;
        }

        // Check file size metrics.
        let check_file_size = |metadata: &mut TestMetadata| {
            if metadata.metrics.file_size.is_empty() {
                return;
            }
            for (key, expected) in metadata.expected_metrics.file_size.clone() {
                let Some(actual) = metadata.metrics.file_size.get(&key).cloned() else {
                    metadata.error_message = format!("Failed to find fileSize probe: {key}");
                    metadata.metrics_errored += 1;
                    return;
                };
                if actual.path != expected.path {
                    metadata.error_message = format!(
                        "Comparing different files at probe \"{key}\": {}, expected is {}.",
                        actual.path, expected.path
                    );
                    metadata.metrics_errored += 1;
                    return;
                }

                let result = check_value(expected.size as f32, actual.size as f32, actual.tolerance);
                if !result.0 {
                    let ss = format!(
                        "File size does not match at probe \"{key}\" for file \"{}\": {}, expected is {}.",
                        expected.path, actual.size, expected.size
                    );
                    append(metadata, &ss);
                    metadata.metrics_failed += 1;
                }
            }
        };
        let check_memory = |metadata: &mut TestMetadata| {
            if metadata.metrics.memory.is_empty() {
                return;
            }
            // Check memory metrics.
            for (key, expected) in metadata.expected_metrics.memory.clone() {
                let Some(actual) = metadata.metrics.memory.get(&key).cloned() else {
                    metadata.error_message = format!("Failed to find memory probe: {key}");
                    metadata.metrics_errored += 1;
                    return;
                };
                let mut error_stream = String::new();
                let (passed, delta) = MemoryProbe::check_peak(&expected, &actual);
                if !passed {
                    let _ = write!(
                        error_stream,
                        "Allocated memory peak size at probe \"{key}\" is {} bytes, expected is {}±{} bytes.",
                        actual.peak,
                        expected.peak,
                        ostream_float(f64::from(delta))
                    );
                    metadata.metrics_failed += 1;
                }

                let (passed, delta) = MemoryProbe::check_allocations(&expected, &actual);
                if !passed {
                    let _ = write!(
                        error_stream,
                        "Number of allocations at probe \"{key}\" is {}, expected is {}±{} allocations.",
                        actual.allocations,
                        expected.allocations,
                        ostream_float(f64::from(delta.round()))
                    );
                    metadata.metrics_failed += 1;
                }

                append(metadata, &error_stream);
            }
        };

        // Check network metrics.
        let check_network = |metadata: &mut TestMetadata| {
            if metadata.metrics.network.is_empty() {
                return;
            }
            for (key, expected) in metadata.expected_metrics.network.clone() {
                let Some(actual) = metadata.metrics.network.get(&key).cloned() else {
                    metadata.error_message = format!("Failed to find network probe: {key}");
                    metadata.metrics_errored += 1;
                    return;
                };
                let mut ss = String::new();
                if actual.requests != expected.requests {
                    let _ = write!(
                        ss,
                        "Number of requests at probe \"{key}\" is {}, expected is {}. ",
                        actual.requests, expected.requests
                    );
                    metadata.metrics_failed += 1;
                }
                if actual.transferred != expected.transferred {
                    let _ = write!(
                        ss,
                        "Transferred data at probe \"{key}\" is {} bytes, expected is {} bytes.",
                        actual.transferred, expected.transferred
                    );
                    metadata.metrics_failed += 1;
                }
                append(metadata, &ss);
            }
        };
        // Check fps metrics
        let check_fps = |metadata: &mut TestMetadata| {
            if metadata.metrics.fps.is_empty() {
                return;
            }
            for (key, expected) in metadata.expected_metrics.fps.clone() {
                let Some(actual) = metadata.metrics.fps.get(&key).cloned() else {
                    metadata.error_message = format!("Failed to find fps probe: {key}");
                    metadata.metrics_errored += 1;
                    return;
                };
                let mut ss = String::new();
                if !check_value(expected.average, actual.average, expected.tolerance).0 {
                    let _ = write!(
                        ss,
                        "Average fps at probe \"{key}\" is {}, expected to be {} with tolerance of {}",
                        ostream_float(f64::from(actual.average)),
                        ostream_float(f64::from(expected.average)),
                        ostream_float(f64::from(expected.tolerance))
                    );
                    metadata.metrics_failed += 1;
                }
                if !check_value(expected.min_one_pc, actual.min_one_pc, expected.tolerance).0 {
                    let _ = write!(
                        ss,
                        "Minimum(1%) fps at probe \"{key}\" is {}, expected to be {} with tolerance of {}",
                        ostream_float(f64::from(actual.min_one_pc)),
                        ostream_float(f64::from(expected.min_one_pc)),
                        ostream_float(f64::from(expected.tolerance))
                    );
                    metadata.metrics_failed += 1;
                }
                append(metadata, &ss);
            }
        };
        // Check gfx metrics
        let check_gfx = |metadata: &mut TestMetadata| {
            if metadata.metrics.gfx.is_empty() {
                return;
            }
            for (probe_name, expected_value) in metadata.expected_metrics.gfx.clone() {
                let Some(actual_value) = metadata.metrics.gfx.get(&probe_name).copied() else {
                    metadata.error_message = format!("Failed to find gfx probe: {probe_name}");
                    metadata.metrics_errored += 1;
                    return;
                };
                let mut ss = String::new();
                let mut check = |metadata: &mut TestMetadata, differs: bool, text: String| {
                    if differs {
                        if !metadata.error_message.is_empty() {
                            ss.push('\n');
                        }
                        ss += &text;
                        metadata.metrics_failed += 1;
                    }
                };

                check(
                    metadata,
                    expected_value.num_draw_calls != actual_value.num_draw_calls,
                    format!(
                        "Number of draw calls at probe\"{probe_name}\" is {}, expected is {}",
                        actual_value.num_draw_calls, expected_value.num_draw_calls
                    ),
                );
                check(
                    metadata,
                    expected_value.num_textures != actual_value.num_textures,
                    format!(
                        "Number of textures at probe \"{probe_name}\" is {}, expected is {}",
                        actual_value.num_textures, expected_value.num_textures
                    ),
                );
                check(
                    metadata,
                    expected_value.num_buffers != actual_value.num_buffers,
                    format!(
                        "Number of vertex and index buffers at probe \"{probe_name}\" is {}, expected is {}",
                        actual_value.num_buffers, expected_value.num_buffers
                    ),
                );
                check(
                    metadata,
                    expected_value.num_frame_buffers != actual_value.num_frame_buffers,
                    format!(
                        "Number of frame buffers at probe \"{probe_name}\" is {}, expected is {}",
                        actual_value.num_frame_buffers, expected_value.num_frame_buffers
                    ),
                );
                check(
                    metadata,
                    expected_value.mem_textures.peak != actual_value.mem_textures.peak,
                    format!(
                        "Allocated texture memory peak size at probe \"{probe_name}\" is {} bytes, expected is {} bytes",
                        actual_value.mem_textures.peak, expected_value.mem_textures.peak
                    ),
                );
                check(
                    metadata,
                    expected_value.mem_index_buffers.peak != actual_value.mem_index_buffers.peak,
                    format!(
                        "Allocated index buffer memory peak size at probe \"{probe_name}\" is {} bytes, expected is {} bytes",
                        actual_value.mem_index_buffers.peak, expected_value.mem_index_buffers.peak
                    ),
                );
                check(
                    metadata,
                    expected_value.mem_vertex_buffers.peak != actual_value.mem_vertex_buffers.peak,
                    format!(
                        "Allocated vertex buffer memory peak size at probe \"{probe_name}\" is {} bytes, expected is {} bytes",
                        actual_value.mem_vertex_buffers.peak, expected_value.mem_vertex_buffers.peak
                    ),
                );

                append(metadata, &ss);
            }
        };

        check_file_size(result_metadata);
        check_memory(result_metadata);
        check_network(result_metadata);
        check_fps(result_metadata);
        check_gfx(result_metadata);
    }

    pub(crate) fn run(&mut self, metadata: &mut TestMetadata) {
        ProxyFileSource::set_tracking_active(false);

        let mut ctx = TestContext::new(metadata);
        // The per-test time limit, stopped when `run` returns.
        let _watchdog_guard = self.watchdog.as_ref().map(crate::watchdog::Watchdog::arm);

        let operations = match parse_test_operations(ctx.metadata) {
            Ok(operations) => operations,
            Err(message) => {
                ctx.metadata.error_message = message;
                ctx.metadata.render_errored += 1;
                return;
            }
        };

        if !ctx.metadata.ignored_test {
            for operation in get_before_operations(&self.manifest) {
                if !operation(&mut ctx) {
                    return;
                }
            }
        }

        let asset_path = self.manifest.get_asset_path();
        let assets_only = !asset_path.is_empty() && in_assets_suite(&ctx.metadata.paths.style_path, asset_path);
        let key = format!(
            "{}/{}/{}/{}/{}",
            ctx.metadata.map_mode as u32,
            ctx.metadata.pixel_ratio,
            u32::from(ctx.metadata.cross_source_collisions),
            ctx.metadata.terrain_skirt_length as u32,
            u32::from(assets_only)
        );

        let result_image = if self.self_check {
            // The operations parsed above don't run: there is no map.
            self_check_image(ctx.metadata)
        } else {
            if !self.maps.contains_key(&key) {
                let Some(factory) = &self.factory else {
                    ctx.metadata.error_message = "no map implementation linked into this runner".to_string();
                    ctx.metadata.render_errored += 1;
                    return;
                };
                let resource_options = ResourceOptions {
                    cache_path: self.manifest.get_cache_path().to_string(),
                    asset_path: asset_path.to_string(),
                    assets_only,
                };
                let created =
                    catch_unwind(AssertUnwindSafe(|| factory(ctx.metadata, &resource_options, &self.impl_options)));
                match created {
                    Ok(Ok(runner_impl)) => {
                        self.maps.insert(key.clone(), runner_impl);
                    }
                    Ok(Err(message)) => {
                        ctx.metadata.error_message = format!("Failed to create the map: {message}");
                        ctx.metadata.render_errored += 1;
                        return;
                    }
                    Err(panic) => {
                        ctx.metadata.error_message = panic_error_message("Creating the map panicked", &panic);
                        ctx.metadata.render_errored += 1;
                        return;
                    }
                }
            }

            ctx.runner_impl = Some(self.maps.get_mut(&key).expect("inserted above").as_mut());
            // C++ catches exceptions only around frontend.render(). A panic
            // here, such as a test's timeout or a map whose runtime stopped
            // after a panic in the library, errors this test instead of
            // ending the run, and drops the map, which may be inconsistent.
            let rendered = catch_unwind(AssertUnwindSafe(|| render_with_map(&mut ctx, &operations)));
            match rendered {
                Ok(image) => image,
                Err(panic) => {
                    ctx.runner_impl = None;
                    ctx.metadata.error_message = panic_error_message("Rendering panicked", &panic);
                    ctx.metadata.render_errored += 1;
                    drop_map(&mut self.maps, &key, &panic);
                    return;
                }
            }
        };

        if !ctx.metadata.ignored_test {
            for operation in get_after_operations(&self.manifest) {
                if !operation(&mut ctx) {
                    return;
                }
            }
        }

        // C++ queries after the operations, the features of the last frame.
        let mut features = Vec::new();
        if !ctx.metadata.render_test && ctx.runner_impl.is_some() {
            // `queryGeometry[0]` and `[1]` are numbers: a point; else a box.
            let is_point = ctx
                .metadata
                .document
                .pointer("/metadata/test/queryGeometry/0")
                .is_some_and(serde_json::Value::is_number)
                && ctx
                    .metadata
                    .document
                    .pointer("/metadata/test/queryGeometry/1")
                    .is_some_and(serde_json::Value::is_number);
            let geometry = if is_point {
                QueryGeometry::Point(ctx.metadata.query_geometry)
            } else {
                QueryGeometry::Box(ctx.metadata.query_geometry_box)
            };
            let options = ctx.metadata.query_options.clone();
            let queried = catch_unwind(AssertUnwindSafe(|| ctx.get_map().query_rendered_features(&geometry, &options)));
            match queried {
                Ok(Ok(result)) => features = result,
                Ok(Err(MapError::Unsupported(what))) => {
                    ctx.fail_unsupported(&what);
                }
                Ok(Err(error)) => {
                    ctx.metadata.error_message = format!("{error:?}");
                    ctx.metadata.render_errored += 1;
                }
                Err(panic) => {
                    ctx.runner_impl = None;
                    ctx.metadata.error_message = panic_error_message("Query panicked", &panic);
                    ctx.metadata.render_errored += 1;
                    drop_map(&mut self.maps, &key, &panic);
                    return;
                }
            }
        }

        if metadata.render_test {
            if !metadata.ignore_probing {
                Self::check_probing_results(metadata);
            }
            self.check_render_test_results(&result_image, metadata);
        } else if metadata.render_errored == 0 {
            self.check_query_test_results(&result_image, &features, metadata);
        }
    }
}

/// The map part of `TestRunner::run`: `resetContext`, the default camera,
/// then `runTest` (or, in tile mode, one `runTest` per covering tile).
fn render_with_map(ctx: &mut TestContext<'_>, operations: &[TestOperation]) -> PremultipliedImage {
    let runner_impl = &mut **ctx.runner_impl.as_mut().expect("runnerImpl");
    if let Err(error) = runner_impl.reset_context(ctx.metadata) {
        return map_error_image(ctx, error);
    }

    if ctx.metadata.map_mode == MapMode::Tile {
        return render_tiles(ctx, operations);
    }

    if let Err(error) = ctx.get_map().jump_to_default_camera() {
        return map_error_image(ctx, error);
    }
    run_test(ctx, operations)
}

fn get_tile_center_coordinates(tile_id: &TileId) -> LatLng {
    let scale = f64::from(1u32 << tile_id.z);
    let tile_center = Point::new(
        (f64::from(tile_id.x) + 0.5) * mln_style::constants::TILE_SIZE_D,
        (f64::from(tile_id.y) + 0.5) * mln_style::constants::TILE_SIZE_D,
    );
    // Projection::unproject(tileCenter, scale) (LatLng::Unwrapped); tile
    // centers are always valid coordinates.
    mln_engine::geo::projection::Projection::unproject(&tile_center, scale, mln_style::geo::WrapMode::Unwrapped)
        .expect("tile center")
}

fn get_tile_screen_pixel_size(pixel_ratio: f32) -> u32 {
    (mln_style::constants::TILE_SIZE_D * f64::from(pixel_ratio)) as u32
}

fn get_image_tile_offset(dims: &std::collections::BTreeSet<u32>, dim: u32, pixel_ratio: f32) -> u32 {
    if let Some(index) = dims.iter().position(|&d| d == dim) {
        index as u32 * get_tile_screen_pixel_size(pixel_ratio)
    } else {
        debug_assert!(false);
        0
    }
}

/// The `MapMode::Tile` branch of `TestRunner::run`: one `runTest` per tile
/// covering the default camera's view, each centered on its tile, copied
/// into one image. C++ also reports the labels that a tile border cuts off
/// from the renderer's placed-symbol debug data, which the runtime doesn't
/// expose: the stitched image shows a cut-off label against the expected
/// one.
fn render_tiles(ctx: &mut TestContext<'_>, operations: &[TestOperation]) -> PremultipliedImage {
    let camera = match ctx.get_map().default_camera() {
        Ok(camera) => camera,
        Err(error) => return map_error_image(ctx, error),
    };
    debug_assert!(camera.zoom.is_some());
    debug_assert!(camera.center.is_some());
    let zoom = camera.zoom.unwrap_or(0.0) as u8;
    let tile_ids = match ctx.get_map().tile_cover_for_camera(&camera, zoom) {
        Ok(tile_ids) => tile_ids,
        Err(error) => return map_error_image(ctx, error),
    };
    debug_assert_ne!(tile_ids, Vec::<TileId>::new());
    let mut x_dims = std::collections::BTreeSet::new();
    let mut y_dims = std::collections::BTreeSet::new();
    for tile_id in &tile_ids {
        x_dims.insert(tile_id.x);
        y_dims.insert(tile_id.y);
        debug_assert_eq!(tile_id.z, zoom);
    }
    let pixel_ratio = ctx.metadata.pixel_ratio;
    let tile_screen_size = get_tile_screen_pixel_size(pixel_ratio);

    let mut result = PremultipliedImage::new(Size::new(
        x_dims.len() as u32 * tile_screen_size,
        y_dims.len() as u32 * tile_screen_size,
    ));
    for tile_id in &tile_ids {
        let reset = {
            let runner_impl = &mut **ctx.runner_impl.as_mut().expect("runnerImpl");
            runner_impl.reset_context(ctx.metadata)
        };
        if let Err(error) = reset {
            return map_error_image(ctx, error);
        }
        let camera_for_tile = CameraOptions { center: Some(get_tile_center_coordinates(tile_id)), ..camera.clone() };
        if let Err(error) = ctx.get_map().jump_to(&camera_for_tile) {
            return map_error_image(ctx, error);
        }

        let result_for_tile = run_test(ctx, operations);
        if !result_for_tile.valid() {
            // C++ returns from `run` here without checking the results (the
            // test then counts as passed); the port errors it.
            ctx.metadata.error_message = format!("Failed rendering tile: {}/{}/{}", tile_id.z, tile_id.x, tile_id.y);
            ctx.metadata.render_errored += 1;
            return PremultipliedImage::default();
        }
        let x_offset = get_image_tile_offset(&x_dims, tile_id.x, pixel_ratio);
        let y_offset = get_image_tile_offset(&y_dims, tile_id.y, pixel_ratio);

        let size = result_for_tile.size;
        if let Err(e) = PremultipliedImage::copy(
            &result_for_tile,
            &mut result,
            Point::new(0, 0),
            Point::new(x_offset, y_offset),
            size,
        ) {
            ctx.metadata.error_message = format!("Failed to copy tile image: {e:?}");
            ctx.metadata.render_errored += 1;
            return PremultipliedImage::default();
        }
    }
    result
}

fn map_error_image(ctx: &mut TestContext<'_>, error: MapError) -> PremultipliedImage {
    match error {
        MapError::Unsupported(what) => {
            ctx.fail_unsupported(&what);
        }
        MapError::Exception(what) => {
            ctx.fail_exception(&what);
        }
        other => {
            ctx.metadata.error_message = format!("{other:?}");
            ctx.metadata.render_errored += 1;
        }
    }
    PremultipliedImage::default()
}

fn run_test(ctx: &mut TestContext<'_>, operations: &[TestOperation]) -> PremultipliedImage {
    let mut result = PremultipliedImage::default();
    for operation in operations {
        if !operation(ctx) {
            return result;
        }
    }

    if ctx.metadata.outputs_image {
        match ctx.get_map().render() {
            Ok(image) => result = image,
            Err(e) => {
                let metadata = ctx.get_metadata();
                metadata.error_message = format!("Rendering failed: {e}");
                metadata.render_errored += 1;
            }
        }
    }
    result
}

/// `--self-check`: the image `checkRenderTestResults` compares first (the
/// first `expected*.png` of the last existing expectation directory). Without
/// one, a transparent image of the test's physical size, as a renderer
/// would return; the comparison then reports the missing expectation.
fn self_check_image(metadata: &TestMetadata) -> PremultipliedImage {
    for dir in metadata.paths.expectations.iter().rev() {
        if filesystem::exists(dir) {
            let entries = read_expected_image_entries(dir);
            if let Some(first) = entries.first() {
                if let Some(image) = std::fs::read(first).ok().and_then(|b| decode_image(&b).ok()) {
                    return image;
                }
                break;
            }
        }
    }
    PremultipliedImage::new(Size::new(
        (metadata.size.width as f32 * metadata.pixel_ratio) as u32,
        (metadata.size.height as f32 * metadata.pixel_ratio) as u32,
    ))
}

/// Drops the map a test panicked in, which may be inconsistent. If the test
/// timed out, it first logs the map's state (`dumpDebugLogs`), so the output
/// says whether a tile never loaded or the frame never drew.
fn drop_map(maps: &mut HashMap<String, Box<dyn TestRunnerImpl>>, key: &str, panic: &Box<dyn std::any::Any + Send>) {
    let Some(mut map) = maps.remove(key) else {
        return;
    };
    if panic.downcast_ref::<crate::watchdog::TestTimedOut>().is_some() {
        // The dump reads a map that a panic left; it must not end the run.
        let _ = catch_unwind(AssertUnwindSafe(|| map.dump_debug_logs()));
    }
}

/// The error of a test that panicked: for a `TestTimedOut` (watchdog.rs),
/// the timeout message and what the test was waiting for, else
/// `"<what>: <panic message>"`.
fn panic_error_message(what: &str, panic: &Box<dyn std::any::Any + Send>) -> String {
    match panic.downcast_ref::<crate::watchdog::TestTimedOut>() {
        Some(timed_out) => format!("{}; {}", timed_out.message(), waiting_for(&ProxyFileSource::pending_requests())),
        None => format!("{what}: {}", panic_message(panic)),
    }
}

/// The requests a test that timed out was still waiting for, or that it
/// waited for none, which points at the map itself.
pub(crate) fn waiting_for(pending: &[(String, Duration)]) -> String {
    const SHOWN: usize = 5;
    if pending.is_empty() {
        return "no resource request was outstanding".to_string();
    }
    let mut list: Vec<String> =
        pending.iter().take(SHOWN).map(|(url, age)| format!("{url} ({:.1} s)", age.as_secs_f64())).collect();
    if pending.len() > SHOWN {
        list.push(format!("and {} more", pending.len() - SHOWN));
    }
    let plural = if pending.len() == 1 { "" } else { "s" };
    format!("waiting for {} request{plural}: {}", pending.len(), list.join(", "))
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// The operation of a manifest probe the runner doesn't know: it errors the
/// test, which would otherwise pass without rendering.
fn unsupported_operation(operation: String) -> TestOperation {
    Box::new(move |ctx: &mut TestContext<'_>| {
        ctx.get_metadata().error_message = format!("Unsupported operation: {operation}");
        ctx.get_metadata().render_errored += 1;
        false
    })
}

fn get_before_operations(manifest: &Manifest) -> TestOperations {
    let mut result: TestOperations = Vec::new();
    for probe in manifest.get_probes() {
        if probe == NETWORK_PROBE_OP {
            result.push(Box::new(|ctx: &mut TestContext<'_>| {
                assert!(!ProxyFileSource::is_tracking_active());
                ProxyFileSource::set_tracking_active(true);
                ctx.get_metadata().metrics.network.entry(format!("{NETWORK_PROBE_OP} - default - start")).or_insert(
                    NetworkProbe::new(ProxyFileSource::get_request_count(), ProxyFileSource::get_transferred_size()),
                );
                true
            }));
            continue;
        }
        if probe == MEMORY_PROBE_OP || probe == GFX_PROBE_OP {
            result.push(unsupported_operation_entry(probe));
            continue;
        }
        result.push(unsupported_operation(probe.clone()));
    }
    result
}

fn get_after_operations(manifest: &Manifest) -> TestOperations {
    let mut result: TestOperations = Vec::new();
    for probe in manifest.get_probes() {
        if probe == NETWORK_PROBE_OP {
            result.push(Box::new(|ctx: &mut TestContext<'_>| {
                ctx.get_metadata().metrics.network.entry(format!("{NETWORK_PROBE_OP} - default - end")).or_insert(
                    NetworkProbe::new(ProxyFileSource::get_request_count(), ProxyFileSource::get_transferred_size()),
                );
                ProxyFileSource::set_tracking_active(false);
                true
            }));
            continue;
        }
        if probe == MEMORY_PROBE_OP || probe == GFX_PROBE_OP {
            result.push(unsupported_operation_entry(probe));
            continue;
        }
        result.push(unsupported_operation(probe.clone()));
    }
    result
}

/// A line diff of the two values' JSON for the report.
#[must_use]
pub(crate) fn simple_diff(result: &Value, expected: &Value) -> String {
    let result_tokens = tokenize(&to_json_value(result));
    let expected_tokens = tokenize(&to_json_value(expected));
    let max_length = result_tokens.len().max(expected_tokens.len());
    let mut diff = String::new();

    diff += "<pre>\n";
    let flush = |vec: &[String], pos: usize, out: &mut String, separator: &str| {
        for item in &vec[pos..] {
            let _ = writeln!(*out, "{separator}{item}");
        }
    };

    for i in 0..max_length {
        if result_tokens.len() <= i {
            flush(&expected_tokens, i, &mut diff, "-");
            break;
        }

        if expected_tokens.len() <= i {
            flush(&result_tokens, i, &mut diff, "+");
            break;
        }

        if result_tokens[i] == expected_tokens[i] {
            let _ = writeln!(diff, "{}", result_tokens[i]);
        } else {
            let _ = writeln!(diff, "<b>-{}</b>", expected_tokens[i]);
            let _ = writeln!(diff, "<b>+{}</b>", result_tokens[i]);
        }
    }
    diff += "</pre>\n";
    diff
}

/// `v` as `std::ostream << float` writes it with the default format (`%g`,
/// precision 6).
#[must_use]
pub(crate) fn ostream_float(v: f64) -> String {
    if v.is_nan() {
        return if v.is_sign_negative() { "-nan" } else { "nan" }.to_string();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-inf" } else { "inf" }.to_string();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    let scientific = format!("{v:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("exponent");
    let exponent: i32 = exponent.parse().expect("exponent");
    let trim = |s: &str| -> String {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() }
    };
    if (-4..6).contains(&exponent) {
        let decimals = (5 - exponent) as usize;
        trim(&format!("{v:.decimals$}"))
    } else {
        format!("{}e{}{:02}", trim(mantissa), if exponent < 0 { '-' } else { '+' }, exponent.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ostream_float_matches_printf_g() {
        let cases = [
            (0.0, "0"),
            (1.0, "1"),
            (0.5, "0.5"),
            (123_456.0, "123456"),
            (1_234_567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (2.5e-7, "2.5e-07"),
            (1.234_567_89, "1.23457"),
            (100.0, "100"),
            (-42.25, "-42.25"),
            (999_999.5, "1e+06"),
        ];
        for (v, expected) in cases {
            assert_eq!(ostream_float(v), expected, "{v}");
        }
    }
}
