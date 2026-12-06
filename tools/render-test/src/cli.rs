use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const USAGE: &str = "\
Usage: render-test --manifest <path> --output <dir> [options]

Runs the render and query tests of a manifest's suites.

Options:
  --manifest <path>          The manifest: its suites, ignores and expectations
  --output <dir>             Where the HTML report and failing tests' images go
  --filter <regex>           Run only the tests whose id the regex matches
  --jobs <n>                 Run the tests in n worker processes
                             (default 1: in this process; 0: one per CPU)
  --timeout <seconds>        Error a test that runs longer (default 60; 0: no limit)
  --tile-worker-codec <n>    Run each map's tile workers in n workers behind the
                             worker codec, as the browser build does (default 0)
  --self-check               Compare each test's expected image with itself
                             instead of rendering
  -h, --help                 Print this help
";

/// How a run runs its tests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arguments {
    /// The manifest of the run's suites.
    pub manifest: PathBuf,
    /// Where the HTML report and failing tests' images go.
    pub output: PathBuf,
    /// A regex that the id of each test to run matches.
    pub filter: Option<String>,
    /// The number of worker processes that run the tests: 1 runs them in
    /// this process, 0 in one worker per CPU.
    pub jobs: usize,
    /// How long a test may run before it errors.
    pub timeout: Option<Duration>,
    /// The number of workers behind the worker codec that run each map's
    /// tile workers; 0 runs them on the map's thread pool.
    pub tile_worker_codec: usize,
    /// Whether each test's first expected image stands in for its render,
    /// so the run checks the suites, the comparison and the report without a
    /// map.
    pub self_check: bool,
    /// The program the workers of `jobs` run, or this program.
    pub worker_program: Option<PathBuf>,
}

impl Arguments {
    /// A run of `manifest`'s tests that writes its report to `output`, with
    /// the default options.
    #[must_use]
    pub fn new(manifest: impl Into<PathBuf>, output: impl Into<PathBuf>) -> Self {
        Arguments {
            manifest: manifest.into(),
            output: output.into(),
            filter: None,
            jobs: 1,
            timeout: Some(Duration::from_secs(60)),
            tile_worker_codec: 0,
            self_check: false,
            worker_program: None,
        }
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Run(Arguments),
    Help,
}

/// Parses the command line, `args` without the program name.
///
/// # Errors
///
/// With a message for an unknown option, a missing value or a value that
/// doesn't parse, and when `--manifest` or `--output` is missing.
pub fn parse_arguments<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = args.into_iter().map(Into::into);
    let mut manifest = None;
    let mut output = None;
    let mut arguments = Arguments::new("", "");
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name.to_owned(), Some(value.to_owned())),
            _ => (arg, None),
        };
        let mut value = || inline.clone().or_else(|| args.next()).ok_or_else(|| format!("{name} needs a value"));
        match name.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--self-check" => arguments.self_check = true,
            "--manifest" => manifest = Some(PathBuf::from(value()?)),
            "--output" => output = Some(PathBuf::from(value()?)),
            "--filter" => arguments.filter = Some(value()?),
            "--jobs" => arguments.jobs = number(&name, &value()?)?,
            "--tile-worker-codec" => arguments.tile_worker_codec = number(&name, &value()?)?,
            "--timeout" => {
                let value = value()?;
                let invalid = || format!("{name} takes a number of seconds, not {value:?}");
                let seconds = value.parse::<f64>().map_err(|_| invalid())?;
                let timeout = Duration::try_from_secs_f64(seconds).map_err(|_| invalid())?;
                arguments.timeout = (seconds > 0.0).then_some(timeout);
            }
            _ => return Err(format!("unknown option {name:?}")),
        }
    }
    arguments.manifest = manifest.ok_or("--manifest is required")?;
    arguments.output = output.ok_or("--output is required")?;
    Ok(Command::Run(arguments))
}

fn number(name: &str, value: &str) -> Result<usize, String> {
    value.parse().map_err(|_| format!("{name} takes a whole number, not {value:?}"))
}

/// The command line's help.
#[must_use]
pub fn usage() -> &'static str {
    USAGE
}
