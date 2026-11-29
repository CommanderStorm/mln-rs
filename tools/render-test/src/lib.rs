//! The render-test runner: renders the style tests of the render suite and
//! compares them with their expected images and results.
//!
//! The runner core reaches the map through [`runner::TestMap`],
//! implemented in [`map`] over an `mln_runtime` map, which an offscreen
//! render session draws, through the runtime's public API. `--self-check`
//! runs the full comparison and reporting path without a map, with each
//! test's expected image as the rendered one.

use std::sync::Arc;

use mln_engine::{Registry, RegistryBuilder};

pub mod file_source;
mod filesystem;
mod jobs;
mod manifest_parser;
pub mod map;
mod metadata;
mod national_grid;
mod parser;
pub mod render_test;
pub mod runner;
mod test_runner_common;
mod watchdog;

pub use map::harness_device;
pub use render_test::run_render_tests;

/// The registrations that the render tests' maps use: the built-ins, and
/// EPSG:27700, the British National Grid, which the
/// `projection/national-grid` tests draw in.
#[must_use]
pub fn registry() -> Arc<Registry> {
    let mut builder = RegistryBuilder::new();
    let registered = mln_builtins::register_builtins(&mut builder)
        .and_then(|()| builder.add_projection(national_grid::national_grid("EPSG:27700")));
    debug_assert_eq!(registered, Ok(()), "the built-ins and the National Grid register into an empty builder");
    builder.build()
}

/// Prints the runner's own events, and the warnings and errors of the library
/// and of the crates it uses, to stderr, unless the program has a subscriber
/// already.
pub fn log_to_stderr() {
    use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
    use tracing_subscriber::util::SubscriberInitExt as _;

    let filter = tracing_subscriber::filter::filter_fn(|metadata| {
        let floor =
            if metadata.target().starts_with("render_test") { tracing::Level::INFO } else { tracing::Level::WARN };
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

#[cfg(test)]
mod tests;
