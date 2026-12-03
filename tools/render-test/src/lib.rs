//! The render-test runner: renders the tests of a manifest's suites and
//! compares them with their expected images, or a query test's features
//! with its expected features.
//!
//! The tests are in the format of the MapLibre Style Spec's shared render
//! suite (testdata/style-spec/README.md). [`manifest`] describes how a run
//! finds them and what it expects of them. A test renders on a
//! [`TestMap`](test_map::TestMap): [`map`]'s draws through `mln_runtime`.

mod cli;
mod compare;
mod file_source;
mod jobs;
pub mod manifest;
pub mod map;
mod national_grid;
pub mod operations;
pub mod options;
mod overlays;
pub mod padding;
mod report;
mod runner;
pub mod test_map;
mod watchdog;

use std::fmt::Debug;
use std::sync::Arc;

pub use cli::{Arguments, Command, parse_arguments, usage};
pub use map::harness_device;
use mln_engine::{Registry, RegistryBuilder};
pub use report::{Statistics, Status, TestResult};
pub use runner::{RunResult, run};

/// The registrations that the render tests' maps use: the built-ins;
/// EPSG:27700, the British National Grid, which the
/// `projection/national-grid` tests draw in; and the debug overlays, which
/// the tests that ask for them draw over their styles.
#[must_use]
pub fn registry() -> Arc<Registry> {
    let mut builder = RegistryBuilder::new();
    let registered = mln_builtins::register_builtins(&mut builder)
        .and_then(|()| builder.add_projection(national_grid::national_grid("EPSG:27700")));
    debug_assert_eq!(registered, Ok(()), "the built-ins and the National Grid register into an empty builder");
    let overlays = builder
        .add_layer_plugin(mln_debug_overlays::CollisionBoxesPlugin::new())
        .and_then(|()| builder.add_layer_plugin(mln_debug_overlays::TileBoundariesPlugin::new()));
    debug_assert!(overlays.is_ok(), "the debug overlays register beside the built-ins");
    builder.build()
}

/// Whether the render tests of a crate's own types pass: the tests of its
/// `render-tests/manifest.json`, on maps of the built-ins and the types that
/// `register` adds, with the tile workers in `tile_worker_codec` workers
/// behind the worker codec (0: on the map's thread pool). `built` and
/// `target_tmpdir` are the test's `CARGO_MANIFEST_DIR` and
/// `CARGO_TARGET_TMPDIR` where it was built ([`package_dir`],
/// [`test_output_dir`]), and the report and each test's images go in `name`
/// in the test output directory.
///
/// # Panics
///
/// Where `register` fails, or the manifest doesn't load.
#[must_use]
pub fn crate_tests_pass<E: Debug>(
    built: &str,
    target_tmpdir: &str,
    name: &str,
    tile_worker_codec: usize,
    register: impl FnOnce(&mut RegistryBuilder) -> Result<(), E>,
) -> bool {
    let manifest = package_dir(built).join("render-tests/manifest.json");
    let mut arguments = Arguments::new(manifest, test_output_dir(target_tmpdir).join(name));
    arguments.tile_worker_codec = tile_worker_codec;
    let mut builder = RegistryBuilder::new();
    mln_builtins::register_builtins(&mut builder).unwrap();
    register(&mut builder).unwrap();
    run(&arguments, Some(map::factory(builder.build()))).unwrap().passed()
}

/// Runs the command line `args`, without the program name, and returns the
/// process's exit code: 0 when the run succeeds, 1 when a test fails, and 2
/// for a usage error or a manifest that doesn't load.
#[must_use]
pub fn main(args: &[String], factory: Option<test_map::MapFactory>) -> i32 {
    if let [flag, dir] = args
        && flag == jobs::WORKER_FLAG
    {
        return jobs::run_worker(std::path::Path::new(dir), factory);
    }
    match parse_arguments(args) {
        Ok(Command::Help) => {
            print!("{}", usage());
            0
        }
        Ok(Command::Run(arguments)) => match run(&arguments, factory) {
            Ok(result) => i32::from(!result.passed()),
            Err(error) => {
                eprintln!("{error}");
                2
            }
        },
        Err(error) => {
            eprintln!("{error}\n\n{}", usage());
            2
        }
    }
}

/// Prints the runner's own events, the map's debug dump that a timed-out test
/// logs, and the warnings and errors of the library and of the crates it uses,
/// to stderr, unless the program has a subscriber already.
pub fn log_to_stderr() {
    use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
    use tracing_subscriber::util::SubscriberInitExt as _;

    let filter = tracing_subscriber::filter::filter_fn(|metadata| {
        // The engine logs only its debug dump at INFO under these targets.
        let target = metadata.target();
        let info = target.starts_with("render_test") || matches!(target, "mln_engine::general" | "mln_engine::timing");
        let floor = if info { tracing::Level::INFO } else { tracing::Level::WARN };
        *metadata.level() <= floor
    });
    let stderr = tracing_subscriber::fmt::layer().with_writer(std::io::stderr).without_time().with_filter(filter);
    let _ = tracing_subscriber::registry().with(stderr).try_init();
}

/// The directory that a test writes its images to: the one that
/// `MLN_TEST_OUTPUT` names, a temporary directory on devices whose tests run
/// from a copy of their package (Android and `OpenHarmony`), or else
/// `target_tmpdir`, the test's `CARGO_TARGET_TMPDIR`, which is on the machine
/// that built it.
#[must_use]
pub fn test_output_dir(target_tmpdir: &str) -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("MLN_TEST_OUTPUT") {
        return dir.into();
    }
    if cfg!(any(target_os = "android", target_env = "ohos")) {
        // `CARGO_TARGET_TMPDIR` is a host path on a device whose root
        // filesystem is read-only; prefer `TMPDIR` or `/data/local/tmp`.
        let base = std::env::var_os("TMPDIR")
            .filter(|dir| !dir.is_empty())
            .map_or_else(|| std::path::PathBuf::from("/data/local/tmp"), std::path::PathBuf::from);
        return base.join("mln-test-output");
    }
    target_tmpdir.into()
}

/// The package's directory: the `CARGO_MANIFEST_DIR` that Cargo sets when
/// it runs a test, which on a device names the package's copy there, or
/// `built`, the package's directory where it was built.
#[must_use]
pub fn package_dir(built: &str) -> std::path::PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| built.into(), std::path::PathBuf::from)
}

#[cfg(test)]
mod tests;
