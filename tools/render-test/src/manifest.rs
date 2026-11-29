//! A manifest names the suites a run's tests come from and what the run
//! expects of them:
//!
//! ```json
//! {
//!   "suites": ["../testdata/mln-rs", "../testdata/style-spec"],
//!   "assets": ["../testdata/assets", "../testdata/style-spec/assets"],
//!   "expectations": "../expectations",
//!   "allowed": ["../allowed.json"],
//!   "ignores": ["../ignores/all.json"]
//! }
//! ```
//!
//! Paths are relative to the manifest. A suite is a directory of tests in
//! `tests/`, each a directory with a `style.json`, and of the files they
//! load in `assets/`. A test's id is its directory's path under `tests/`.
//! A test loads a `local://` URL from its own suite's assets, then from the
//! directories of `assets` in order. It doesn't load another suite's assets,
//! whose files could stand in for ones that its suite means to be missing.
//!
//! `expectations` holds more expected images and results of tests, by test
//! id: a test passes if it matches any of its own or these. Its
//! `reasons.json` maps each test id there to why mln-rs means to draw what
//! they show rather than what the test's own show. An `allowed` file maps test ids to
//! `{"allowed": <fraction>, "reason": "..."}`, the fraction of pixels that
//! may differ in place of the test's own. An ignore file maps test ids to
//! why they are expected to fail; a test whose reason starts with "skip"
//! doesn't run.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::compare::expected_files;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile {
    suites: Vec<PathBuf>,
    #[serde(default)]
    assets: Vec<PathBuf>,
    expectations: Option<PathBuf>,
    #[serde(default)]
    allowed: Vec<PathBuf>,
    #[serde(default)]
    ignores: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allowed {
    allowed: f64,
    #[expect(dead_code, reason = "documents the value in the file")]
    reason: String,
}

/// A test of a manifest's suites, with what the manifest expects of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TestCase {
    /// The test's directory under its suite's `tests/`.
    pub id: String,
    /// The test's directory.
    pub dir: PathBuf,
    /// The directories that `local://` URLs load from, in order.
    pub assets: Vec<PathBuf>,
    /// The directory of the manifest's expectations of this test, if it has
    /// one.
    pub expectations: Option<PathBuf>,
    /// The fraction of pixels that may differ, in place of the test's own.
    pub allowed: Option<f64>,
    /// Why the test is expected to fail, if it is.
    pub ignored: Option<String>,
}

impl TestCase {
    /// Whether the test doesn't run: its ignore reason starts with "skip".
    #[must_use]
    pub fn skipped(&self) -> bool {
        self.ignored.as_deref().is_some_and(|reason| reason.starts_with("skip"))
    }

    /// The test's expected images or results, the files whose names start
    /// with "expected" and end with `extension`: its own, then the
    /// manifest's.
    #[must_use]
    pub fn expected_files(&self, extension: &str) -> Vec<PathBuf> {
        let mut files = self.own_expected_files(extension);
        if let Some(expectations) = &self.expectations {
            files.extend(expected_files(expectations, extension));
        }
        files
    }

    /// The test's own expected images or results, without the manifest's.
    #[must_use]
    pub fn own_expected_files(&self, extension: &str) -> Vec<PathBuf> {
        expected_files(&self.dir, extension)
    }
}

/// The tests of the manifest at `path`, sorted by id.
///
/// # Errors
///
/// When the manifest or a file it names doesn't read or parse, two suites
/// have a test of the same id, or an ignore, allowed or expectation names
/// a test that no suite has.
pub fn load(path: &Path) -> Result<Vec<TestCase>, String> {
    let base = path.parent().unwrap_or(Path::new(""));
    let manifest: ManifestFile = read_json(path)?;
    let suites: Vec<PathBuf> = manifest.suites.iter().map(|suite| base.join(suite)).collect();
    let assets: Vec<PathBuf> = manifest.assets.iter().map(|dir| base.join(dir)).collect();

    let mut tests = BTreeMap::new();
    for suite in &suites {
        let root = suite.join("tests");
        if !root.is_dir() {
            // The style spec's suite is downloaded, not checked in.
            return Err(format!(
                "{} is missing: `mise deps install --force style-spec-tests` downloads the style spec's tests",
                root.display()
            ));
        }
        let mut dirs = Vec::new();
        find_tests(&root, &mut dirs).map_err(|e| format!("{}: {e}", root.display()))?;
        let own_assets = suite.join("assets");
        let mut test_assets: Vec<PathBuf> = Some(own_assets.clone()).filter(|dir| dir.is_dir()).into_iter().collect();
        test_assets.extend(assets.iter().filter(|dir| **dir != own_assets).cloned());
        for dir in dirs {
            let id = test_id(&root, &dir);
            let test = TestCase {
                id: id.clone(),
                dir,
                assets: test_assets.clone(),
                expectations: None,
                allowed: None,
                ignored: None,
            };
            if let Some(other) = tests.insert(id.clone(), test) {
                return Err(format!("{id} is a test of two suites: {} and {}", other.dir.display(), suite.display()));
            }
        }
    }

    let mut unknown = Vec::new();
    for file in &manifest.ignores {
        let file = base.join(file);
        for (id, reason) in read_json::<BTreeMap<String, String>>(&file)? {
            match tests.get_mut(&id) {
                Some(test) if test.ignored.is_some() => {
                    return Err(format!("{id} is ignored twice, the second time in {}", file.display()));
                }
                Some(test) => test.ignored = Some(reason),
                None => unknown.push(format!("{id} (in {})", file.display())),
            }
        }
    }
    for file in &manifest.allowed {
        let file = base.join(file);
        for (id, allowed) in read_json::<BTreeMap<String, Allowed>>(&file)? {
            match tests.get_mut(&id) {
                Some(test) => test.allowed = Some(allowed.allowed),
                None => unknown.push(format!("{id} (in {})", file.display())),
            }
        }
    }
    if let Some(expectations) = &manifest.expectations {
        let root = base.join(expectations);
        let reasons_file = root.join("reasons.json");
        let mut reasons: BTreeMap<String, String> = read_json(&reasons_file)?;
        let mut dirs = Vec::new();
        find_expectations(&root, &mut dirs).map_err(|e| format!("{}: {e}", root.display()))?;
        for dir in dirs {
            let id = test_id(&root, &dir);
            if reasons.remove(&id).is_none_or(|reason| reason.trim().is_empty()) {
                return Err(format!("{id} has expected images in {} but no reason in reasons.json", root.display()));
            }
            match tests.get_mut(&id) {
                Some(test) => test.expectations = Some(dir),
                None => unknown.push(format!("{id} (in {})", root.display())),
            }
        }
        if let Some(id) = reasons.keys().next() {
            return Err(format!(
                "{} gives a reason for {id}, which has no expected images there",
                reasons_file.display()
            ));
        }
    }
    if !unknown.is_empty() {
        return Err(format!("the manifest names tests that no suite has: {}", unknown.join(", ")));
    }
    Ok(tests.into_values().collect())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let text = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// `dir`'s path under `root`, with `/` between its components.
fn test_id(root: &Path, dir: &Path) -> String {
    let relative = dir.strip_prefix(root).expect("a test is under its root");
    relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// The directories under `dir` that hold a `style.json`.
fn find_tests(dir: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if dir.join("style.json").is_file() {
        found.push(dir.to_path_buf());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            find_tests(&path, found)?;
        }
    }
    Ok(())
}

/// The directories under `dir` that hold an expected image or result.
fn find_expectations(dir: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut expects = false;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            find_expectations(&path, found)?;
        } else if path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("expected")) {
            expects = true;
        }
    }
    if expects {
        found.push(dir.to_path_buf());
    }
    Ok(())
}
