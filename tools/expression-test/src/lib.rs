//! Runs expression tests: each an expression, the inputs it evaluates for,
//! and what it parses, serializes and evaluates to, in the format of the
//! MapLibre Style Spec's expression tests.
//!
//! The tests come in suites, each a directory of tests in `tests/`, each test
//! a directory with a `test.json`: `testdata/style-spec`, the style spec's,
//! and `testdata/mln-rs`, mln-rs's own. A test's id is its directory's path
//! under `tests/`.

mod parser;
pub mod runner;
mod test_runner_common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use parser::parse_test_data;
use runner::{TestRunOutput, TestStats, run_expression_test};

/// The suites of the package: the style spec's, which `mise deps install`
/// downloads, and mln-rs's own, checked in. The package
/// directory is the one Cargo names when it runs the tests or the runner,
/// which on a device is the package's copy, else the one this was built in.
#[must_use]
pub fn suites() -> Vec<PathBuf> {
    let package =
        std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
    ["style-spec", "mln-rs"].into_iter().map(|suite| package.join("testdata").join(suite)).collect()
}

/// The `test.json` files under `dir`, sorted.
fn find_tests(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|entry| entry.ok().map(|entry| entry.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            find_tests(&path, found);
        } else if path.file_name().is_some_and(|name| name == "test.json") {
            found.push(path);
        }
    }
}

/// Runs the tests of `suites` whose ids contain `filter`. `verbose` prints
/// each test's result. The tests expect `en-US` of an expression that names
/// no locale, so that becomes the process's default locale.
///
/// # Panics
///
/// When a suite has no tests, or the process's default locale was set to
/// another before.
#[must_use]
pub fn run(suites: &[PathBuf], filter: Option<&str>, verbose: bool) -> TestStats {
    mln_style::expression::set_default_locale("en-US").expect("the default locale");
    let mut stats = TestStats::default();
    for suite in suites {
        let root = suite.join("tests");
        let mut paths = Vec::new();
        find_tests(&root, &mut paths);
        // The style spec's suite is downloaded, not checked in.
        assert!(
            !paths.is_empty(),
            "no tests in {}: `mise deps install --force style-spec-tests` downloads the style spec's tests",
            root.display()
        );
        for path in paths {
            let dir = path.parent().expect("a test's directory");
            let relative = dir.strip_prefix(&root).expect("a test under its suite");
            let id = relative.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/");
            if filter.is_some_and(|filter| !id.contains(filter)) {
                continue;
            }
            let result = parse_test_data(&path).and_then(|mut data| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_expression_test(&mut data, &id))).map_err(
                    |panic| {
                        let message = panic
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                            .unwrap_or_default();
                        format!("The test panicked: {message}")
                    },
                )
            });
            match result {
                Ok(output) if output.passed => {
                    if verbose {
                        println!("* passed {id}");
                    }
                    stats.passed.push(output);
                }
                Ok(output) => {
                    if verbose {
                        print!("* failed {id}\n{}", output.text);
                    }
                    stats.failed.push(output);
                }
                Err(error) => {
                    if verbose {
                        println!("* errored {id}\n{error}");
                    }
                    stats.errored.push(TestRunOutput { id, text: error, ..TestRunOutput::default() });
                }
            }
        }
    }
    stats
}

/// Whether the target formats numbers and compares strings with ICU4X,
/// rather than the platform's own locale support.
const ICU4X: bool = !cfg!(any(target_family = "wasm", target_vendor = "apple", target_os = "android"));

/// The entries of the package's `expected_failures.txt` for this target: a
/// test's id, or one of its inputs as `<id>#<index>`, the 0-based index into
/// its `inputs`. An entry that ends in `[icu4x]` fails only on targets that
/// use ICU4X.
///
/// # Panics
///
/// When the file doesn't read.
#[must_use]
pub fn expected_failures() -> BTreeSet<String> {
    let package =
        std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
    let text = std::fs::read_to_string(package.join("expected_failures.txt")).expect("expected_failures.txt");
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| match line.strip_suffix("[icu4x]") {
            Some(entry) => ICU4X.then(|| entry.trim_end().to_owned()),
            None => Some(line.to_owned()),
        })
        .collect()
}

/// The entries of an expected failures list that `test` fails: the whole
/// test, or the inputs it evaluates differently when only inputs differ.
#[must_use]
pub fn failures(test: &TestRunOutput) -> Vec<String> {
    if test.failed_inputs.is_empty() {
        vec![test.id.clone()]
    } else {
        test.failed_inputs.iter().map(|input| format!("{}#{input}", test.id)).collect()
    }
}

/// Whether `expected` lists every failure of `test`.
#[must_use]
pub fn failed_as_expected(test: &TestRunOutput, expected: &BTreeSet<String>) -> bool {
    expected.contains(&test.id) || failures(test).iter().all(|failure| expected.contains(failure))
}

pub fn print_stats(stats: &TestStats) {
    let count = stats.test_count();
    let percent = |n: usize| if count == 0 { 0.0 } else { 100.0 * n as f64 / count as f64 };
    for (tests, what) in [(&stats.passed, "passed"), (&stats.failed, "failed"), (&stats.errored, "errored")] {
        if !tests.is_empty() {
            println!("{} {what} ({:.1}%)", tests.len(), percent(tests.len()));
        }
    }
}
