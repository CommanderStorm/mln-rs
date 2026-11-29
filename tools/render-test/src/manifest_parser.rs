use std::collections::BTreeSet;

use regex::Regex;

use crate::filesystem;
use crate::log::{self, Event};
use crate::metadata::TestPaths;
use crate::parser::read_json;

/// A parsed test manifest.
#[derive(Clone, Debug, Default)]
pub(crate) struct Manifest {
    manifest_path: String,
    test_root_path: String,
    result_path: String,
    cache_path: String,
    asset_path: String,
    ignores: Vec<(String, String)>,
    test_paths: Vec<TestPaths>,
    /// Iterated in sorted order.
    probes: BTreeSet<String>,
}

impl Manifest {
    #[must_use]
    pub(crate) fn ignores(&self) -> &[(String, String)] {
        &self.ignores
    }
    #[must_use]
    pub(crate) fn test_paths(&self) -> &[TestPaths] {
        &self.test_paths
    }
    #[must_use]
    pub(crate) fn test_root_path(&self) -> &str {
        &self.test_root_path
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn manifest_path(&self) -> &str {
        &self.manifest_path
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn result_path(&self) -> &str {
        &self.result_path
    }
    #[must_use]
    pub(crate) fn cache_path(&self) -> &str {
        &self.cache_path
    }
    /// The directory whose files stand in for the cache's
    /// `local://` resources, or empty.
    #[must_use]
    pub(crate) fn asset_path(&self) -> &str {
        &self.asset_path
    }
    #[must_use]
    pub(crate) fn probes(&self) -> &BTreeSet<String> {
        &self.probes
    }

    /// Shuffles the tests into an order that depends only on `seed`.
    pub(crate) fn do_shuffle(&mut self, seed: u32) {
        fastrand::Rng::with_seed(u64::from(seed)).shuffle(&mut self.test_paths);
    }
}

fn parse_ignores(ignores_paths: &[String]) -> Vec<(String, String)> {
    let mut ignores = Vec::new();
    for path in ignores_paths {
        let Ok(members) = crate::parser::read_json_object_members(path) else {
            continue;
        };
        for (ignore, reason) in members {
            // A reason that isn't a string is empty.
            let reason = reason.as_str().unwrap_or_default().to_string();
            ignores.push((ignore, reason));
        }
    }
    ignores
}

/// The directories that may hold a test's expected.png and metrics.json:
/// `default_expectation_path`, the absolute path of the test's style.json,
/// then `test_id` under each of the absolute `expectated_paths`.
fn test_expectations(default_expectation_path: &str, test_id: &str, expectated_paths: &[String]) -> Vec<String> {
    let mut expectations = vec![default_expectation_path.to_string()];
    for expected_path in expectated_paths {
        expectations.push(filesystem::join(expected_path, test_id));
    }
    expectations
}

/// `path` resolved against `manifest_path` if it is relative, in normal
/// form; empty, with a warning, if it doesn't exist.
fn valid_path(manifest_path: &str, path: &str) -> String {
    let mut result = path.to_string();
    if filesystem::is_relative(&result) {
        result = filesystem::join(manifest_path, &result);
    }
    if filesystem::exists(&result) {
        return filesystem::lexically_normal(&result);
    }
    log::warning(Event::General, &format!("Invalid path is provided inside the manifest file: {path}"));
    String::new()
}

pub(crate) struct ManifestParser;

impl ManifestParser {
    pub(crate) fn parse_manifest(manifest_path: &str, mut test_filter: String) -> Option<Manifest> {
        let mut manifest = Manifest::default();
        let file_path = manifest_path;
        manifest.manifest_path = filesystem::remove_filename(manifest_path);

        let Ok(document) = read_json(file_path) else {
            log::error(Event::General, &format!("Provided manifest file: {file_path} is not a valid json"));
            return None;
        };

        let invalid = |what: &str| {
            log::warning(Event::General, &format!("Invalid {what} is provided inside the manifest file: {file_path}"));
        };

        if let Some(result_path_value) = document.get("result_path") {
            let Some(result_path) = result_path_value.as_str() else {
                invalid("result_path");
                return None;
            };
            manifest.result_path = filesystem::join(&valid_path(&manifest.manifest_path, result_path), "");
            if manifest.result_path.is_empty() {
                return None;
            }
        }
        if let Some(cache_path_value) = document.get("cache_path") {
            let Some(cache_path) = cache_path_value.as_str() else {
                invalid("cache_path");
                return None;
            };
            manifest.cache_path = filesystem::join(&valid_path(&manifest.manifest_path, "."), cache_path);
            if manifest.cache_path.is_empty() {
                return None;
            }
        }
        if let Some(asset_path_value) = document.get("asset_path") {
            let Some(asset_path) = asset_path_value.as_str() else {
                invalid("asset_path");
                return None;
            };
            manifest.asset_path = valid_path(&manifest.manifest_path, asset_path);
            if manifest.asset_path.is_empty() {
                return None;
            }
        }
        let mut base_test_path = String::new();
        if let Some(test_path_value) = document.get("base_test_path") {
            let Some(test_path) = test_path_value.as_str() else {
                invalid("base_test_path");
                return None;
            };
            base_test_path = valid_path(&manifest.manifest_path, test_path);
            if base_test_path.is_empty() {
                return None;
            }
        }
        let mut expected_metric_path = String::new();
        if let Some(metric_path_value) = document.get("metric_path") {
            let Some(metric_path) = metric_path_value.as_str() else {
                invalid("metric_path");
                return None;
            };
            expected_metric_path = valid_path(&manifest.manifest_path, metric_path);
            if expected_metric_path.is_empty() {
                return None;
            }
        }
        let mut expectation_paths: Vec<String> = Vec::new();
        if let Some(expectation_path_value) = document.get("expectation_paths") {
            let Some(values) = expectation_path_value.as_array() else {
                log::warning(
                    Event::General,
                    &format!("Provided expectation_paths inside the manifest file: {file_path} is not a valid array"),
                );
                return None;
            };
            for value in values {
                let Some(value) = value.as_str() else {
                    invalid("expectation path item");
                    return None;
                };
                expectation_paths.push(valid_path(&manifest.manifest_path, value));
                if expectation_paths.last().is_some_and(String::is_empty) {
                    return None;
                }
            }
        }
        let mut ignore_paths: Vec<String> = Vec::new();
        if let Some(ignore_path_value) = document.get("ignore_paths") {
            let Some(values) = ignore_path_value.as_array() else {
                log::warning(
                    Event::General,
                    &format!("Provided ignore_paths inside the manifest file: {file_path} is not a valid array"),
                );
                return None;
            };
            for value in values {
                let Some(value) = value.as_str() else {
                    invalid("ignore path item");
                    return None;
                };
                ignore_paths.push(valid_path(&manifest.manifest_path, value));
                if ignore_paths.last().is_some_and(String::is_empty) {
                    return None;
                }
            }
            manifest.ignores = parse_ignores(&ignore_paths);
        }

        if let Some(probes_value) = document.get("probes") {
            let Some(values) = probes_value.as_array() else {
                log::warning(
                    Event::General,
                    &format!("Provided probes inside the manifest file: {file_path} is not a valid array"),
                );
                return None;
            };
            for value in values {
                let Some(value) = value.as_str() else {
                    invalid("probe type");
                    return None;
                };
                manifest.probes.insert(value.to_string());
            }
        }

        if test_filter.is_empty()
            && let Some(filter_value) = document.get("filter")
        {
            let Some(filter) = filter_value.as_str() else {
                invalid("filter");
                return None;
            };
            test_filter = filter.to_string();
        }

        manifest.test_root_path = base_test_path;
        if manifest.test_root_path.ends_with('/') {
            manifest.test_root_path.pop();
        }
        if manifest.manifest_path.ends_with('/') {
            manifest.manifest_path.pop();
        }
        if manifest.result_path.is_empty() {
            manifest.result_path = manifest.manifest_path.clone();
        } else if manifest.result_path.ends_with('/') {
            manifest.result_path.pop();
        }

        // Without a base_test_path, there are no tests to list.
        if manifest.test_root_path.is_empty() {
            log::error(Event::General, &format!("No base_test_path is provided inside the manifest file: {file_path}"));
            return None;
        }

        // A test runs when the filter matches part of its path.
        let filter = if test_filter.is_empty() {
            None
        } else {
            match Regex::new(&test_filter) {
                Ok(regex) => Some(regex),
                Err(e) => {
                    log::error(Event::General, &format!("Invalid test filter '{test_filter}': {e}"));
                    return None;
                }
            }
        };

        let path = manifest.test_root_path.clone();
        let entries = match filesystem::recursive_directory_entries(&path) {
            Ok(entries) => entries,
            Err(e) => {
                log::error(Event::General, &format!("Cannot list {path}: {e}"));
                return None;
            }
        };
        let root_length = manifest.test_root_path.len();
        for test_path in entries {
            // Skip paths that fail regexp search.
            if let Some(filter) = &filter
                && !filter.is_match(&test_path)
            {
                continue;
            }

            if filesystem::filename(&test_path) == "style.json" {
                let default_expectation_path = filesystem::remove_filename(&test_path);
                let test_id = default_expectation_path[root_length + 1..].to_string();

                let expected_metric_paths = vec![expected_metric_path.clone()];
                manifest.test_paths.push(TestPaths::new(
                    test_path,
                    test_expectations(&default_expectation_path, &test_id, &expectation_paths),
                    test_expectations(&default_expectation_path, &test_id, &expected_metric_paths),
                ));
            }
        }

        Some(manifest)
    }
}
