//! `--jobs <n>`: a run's tests in n worker processes.
//!
//! The run's process writes the arguments and the tests to a work
//! directory and starts the workers, `<program> --render-test-worker <dir>`.
//! A worker takes the first test that no worker has taken by creating
//! `claims/<index>`, which only one process can, runs it and writes its
//! result to `results/<index>`, until every test is taken. The run relays
//! the workers' output and reads the results in test order. A worker that
//! dies errors the test it was running, and another worker takes its place.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::cli::Arguments;
use crate::manifest::TestCase;
use crate::report::TestResult;
use crate::runner::Runner;
use crate::test_map::MapFactory;

/// The option that makes the program a worker:
/// `<program> --render-test-worker <dir>`.
pub(crate) const WORKER_FLAG: &str = "--render-test-worker";

const RUN_FILE: &str = "run.json";
const CLAIMS_DIR: &str = "claims";
const RESULTS_DIR: &str = "results";

/// The number of workers for `--jobs <requested>` and `tests` tests: one per
/// CPU for 0, and no more than there are tests. Below 2 the tests run in the
/// run's process.
pub(crate) fn job_count(requested: usize, tests: usize) -> usize {
    let jobs =
        if requested == 0 { std::thread::available_parallelism().map_or(1, NonZeroUsize::get) } else { requested };
    jobs.min(tests)
}

/// What the workers of a run share.
#[derive(Serialize, Deserialize)]
struct Run {
    arguments: Arguments,
    tests: Vec<TestCase>,
}

/// Runs `tests` in `jobs` workers, and returns their results in order.
pub(crate) fn run_jobs(arguments: &Arguments, tests: &[TestCase], jobs: usize) -> Vec<TestResult> {
    let dir = arguments.output.join(".render-test-jobs");
    let (mut crashes, not_run) = match start(arguments, tests, &dir) {
        Ok(program) => {
            (supervise(&program, &dir, jobs), "No worker ran this test: the workers exited (see above)".to_owned())
        }
        Err(e) => {
            tracing::error!(path = %dir.display(), error = %e, "Failed to prepare the render-test workers");
            (BTreeMap::new(), format!("No worker ran this test: {e}"))
        }
    };
    let results = tests
        .iter()
        .enumerate()
        .map(|(index, test)| {
            let error = match read_result(&dir, index) {
                Ok(Some(result)) => return result,
                Ok(None) => crashes.remove(&index).unwrap_or_else(|| not_run.clone()),
                Err(e) => format!("Failed to read the test's result: {e}"),
            };
            let result = TestResult::errored(&test.id, test.ignored.clone(), error);
            println!("{}", result.line());
            result
        })
        .collect();
    if let Err(e) = fs::remove_dir_all(&dir) {
        tracing::warn!(path = %dir.display(), error = %e, "Failed to remove the render-test workers directory");
    }
    results
}

/// Prepares the work directory `dir`, and returns the program the workers
/// run.
fn start(arguments: &Arguments, tests: &[TestCase], dir: &Path) -> io::Result<PathBuf> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::create_dir_all(dir.join(CLAIMS_DIR))?;
    fs::create_dir_all(dir.join(RESULTS_DIR))?;
    let run = Run { arguments: arguments.clone(), tests: tests.to_vec() };
    fs::write(dir.join(RUN_FILE), serde_json::to_vec(&run)?)?;
    arguments.worker_program.clone().map_or_else(std::env::current_exe, Ok)
}

/// Starts `jobs` workers and waits for them, replacing each that exits
/// unsuccessfully while it runs a test. Returns those tests, with how their
/// workers exited.
fn supervise(program: &Path, dir: &Path, jobs: usize) -> BTreeMap<usize, String> {
    let crashes = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                loop {
                    let (status, pid) = match run_worker_process(program, dir) {
                        Ok(exited) => exited,
                        Err(e) => {
                            tracing::error!(path = %program.display(), error = %e, "Failed to run the render-test worker");
                            return;
                        }
                    };
                    if status.success() {
                        return;
                    }
                    let running = unfinished_claims(dir, pid);
                    if running.is_empty() {
                        // A worker that fails before it takes a test would
                        // fail again.
                        tracing::error!(%status, "A render-test worker exited");
                        return;
                    }
                    let mut crashes = crashes.lock();
                    for index in running {
                        crashes.insert(index, format!("The worker running this test exited ({status})"));
                    }
                }
            });
        }
    });
    crashes.into_inner()
}

/// Runs a worker to its end, relaying its output. Returns how it exited
/// and its process id.
fn run_worker_process(program: &Path, dir: &Path) -> io::Result<(ExitStatus, u32)> {
    let mut command = Command::new(program);
    command.arg(WORKER_FLAG).arg(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Multiple worker processes starting on a cold macOS Metal shader cache
    // contend on `libCoreFSCache`'s file lock and can stall device or shader
    // initialization past the per-test timeout.
    #[cfg(target_os = "macos")]
    if std::env::var_os("MTL_SHADER_CACHE_DISABLE").is_none() {
        command.env("MTL_SHADER_CACHE_DISABLE", "1");
    }
    let mut child = command.spawn()?;
    let pid = child.id();
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    // `print!`, so that a test harness captures the output as the run's own.
    std::thread::scope(|scope| {
        scope.spawn(|| relay(stderr, |line| eprint!("{line}")));
        relay(stdout, |line| print!("{line}"));
    });
    Ok((child.wait()?, pid))
}

fn relay(stream: impl Read, mut write: impl FnMut(&str)) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
        write(&String::from_utf8_lossy(&line));
        line.clear();
    }
}

/// The tests that the worker `pid` took and didn't finish.
fn unfinished_claims(dir: &Path, pid: u32) -> Vec<usize> {
    let Ok(entries) = fs::read_dir(dir.join(CLAIMS_DIR)) else {
        return Vec::new();
    };
    let pid = pid.to_string();
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let index: usize = entry.file_name().to_str()?.parse().ok()?;
            let finished = dir.join(RESULTS_DIR).join(index.to_string()).exists();
            (!finished && fs::read_to_string(entry.path()).ok()? == pid).then_some(index)
        })
        .collect()
}

/// A worker: runs the tests of the run in `dir` that no other worker has
/// taken, until every test is taken. Returns the process's exit code.
pub(crate) fn run_worker(dir: &Path, factory: Option<MapFactory>) -> i32 {
    let run: Run = match fs::read(dir.join(RUN_FILE)).and_then(|bytes| Ok(serde_json::from_slice(&bytes)?)) {
        Ok(run) => run,
        Err(e) => {
            tracing::error!(path = %dir.join(RUN_FILE).display(), error = %e, "Failed to read the worker run file");
            return 1;
        }
    };
    let runner = Runner::new(&run.arguments, factory);
    for (index, test) in run.tests.iter().enumerate() {
        match claim(dir, index) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                tracing::error!(index, error = %e, "Failed to take a test");
                return 1;
            }
        }
        let result = runner.run(test);
        println!("{}", result.line());
        if let Err(e) = write_result(dir, index, &result) {
            tracing::error!(index, error = %e, "Failed to write the result of a test");
            return 1;
        }
    }
    0
}

/// Takes test `index` unless another worker has: whether this one did.
fn claim(dir: &Path, index: usize) -> io::Result<bool> {
    let path = dir.join(CLAIMS_DIR).join(index.to_string());
    match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            file.write_all(std::process::id().to_string().as_bytes())?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

fn write_result(dir: &Path, index: usize, result: &TestResult) -> io::Result<()> {
    // Renamed into place, so that a worker that dies while it writes leaves
    // no result.
    let path = dir.join(RESULTS_DIR).join(index.to_string());
    let partial = path.with_extension("partial");
    fs::write(&partial, serde_json::to_vec(result)?)?;
    fs::rename(partial, path)
}

/// The result of test `index`, or `None` if no worker finished it.
fn read_result(dir: &Path, index: usize) -> io::Result<Option<TestResult>> {
    match fs::read(dir.join(RESULTS_DIR).join(index.to_string())) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
