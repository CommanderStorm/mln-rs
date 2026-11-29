// `--jobs` (src/jobs.rs) over a part of the suites, as a self-check: the
// same results and report as a run in one process, and errored tests when
// no worker runs.

use std::path::Path;

use render_test::{Arguments, RunResult, Status};

use crate::suite;

// Tests that run, ignored ones and skipped ones.
const FILTER: &str = "^(static/background-color|runtime/custom-layer-js|placement/debug)/";

fn self_check(name: &str, jobs: usize, worker_program: &Path) -> (RunResult, String) {
    let mut arguments: Arguments = suite::arguments(name);
    arguments.self_check = true;
    arguments.filter = Some(FILTER.to_owned());
    arguments.jobs = jobs;
    arguments.worker_program = Some(worker_program.to_path_buf());
    let result = suite::run(&arguments, None);
    let stem = arguments.manifest.file_stem().unwrap().to_str().unwrap().to_owned();
    let report = std::fs::read_to_string(arguments.output.join(format!("{stem}.html"))).unwrap();
    assert!(!arguments.output.join(".render-test-jobs").exists());
    (result, report)
}

#[test]
fn jobs_match_a_run_in_one_process() {
    let worker = Path::new(env!("CARGO_BIN_EXE_render-test"));
    let (sequential, sequential_report) = self_check("jobs_sequential", 1, worker);
    let (parallel, parallel_report) = self_check("jobs_parallel", 3, worker);

    assert!(sequential.passed());
    assert!(sequential.statistics.passed > 0 && sequential.statistics.ignored_passed > 0);
    assert!(!sequential.results.iter().any(|result| result.id.starts_with("runtime/custom-layer-js/")));
    assert_eq!(parallel.results, sequential.results);
    assert!(parallel_report == sequential_report, "the reports differ");
}

#[test]
fn every_test_errors_without_workers() {
    let (result, report) = self_check("jobs_no_worker", 2, Path::new("/nonexistent/render-test"));

    assert!(!result.passed());
    assert!(result.statistics.errored > 0);
    for result in &result.results {
        assert_eq!(result.status, Status::Errored, "{}", result.id);
        assert!(result.error.as_deref().unwrap().starts_with("No worker ran this test"), "{:?}", result.error);
    }
    assert!(report.contains("No worker ran this test"));
}
