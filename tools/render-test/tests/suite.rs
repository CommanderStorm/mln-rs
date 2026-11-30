// Runs the suites with the manifest for the OS and backend, with the HTML
// report and each test's images in <name> in the test output directory
// (render_test::test_output_dir).
//
// Fill outlines are 2 px wide, as MapLibre Native draws them on OpenGL and
// Vulkan, where WebGPU on a CPU rasterizer and D3D12 draw them 1 px wide
// (ignores/1px-outlines.json): D3D12 has no wide lines. Every GPU but
// Apple's draws a few tests a little differently (ignores/non-apple.json),
// and the Metal backend some others (ignores/metal.json). Android's Vulkan
// manifest adds what Mali GPUs draw differently (ignores/mali.json), as the
// Pixel 9 that CI tests on has, and OpenHarmony's what the emulator's Mesa
// llvmpipe draws differently (ignores/ohos-llvmpipe.json). WebGPU on Windows
// adds what hangs there (ignores/windows-wgpu.json).
//
// The tests run in worker processes of the package's render-test binary
// (`--jobs`, src/jobs.rs): one per CPU, or $MLN_RENDER_TEST_JOBS (1: in the
// test's process), which the target environments whose devices run a test
// from a copy of its package set to 1, since the copy lacks that binary.

use std::path::PathBuf;

use render_test::test_map::MapFactory;
use render_test::{Arguments, RunResult};

/// The manifest for the OS and the backend that `MLN_RENDER_BACKEND` names.
pub(crate) fn manifest() -> PathBuf {
    let name = match std::env::var("MLN_RENDER_BACKEND").map(|backend| backend.to_ascii_lowercase()).as_deref() {
        Ok("metal") => "macos-metal",
        _ if cfg!(target_vendor = "apple") => "macos-wgpu",
        Ok("gl" | "gl-desktop") if cfg!(target_env = "ohos") => "ohos-opengl",
        Ok("gl" | "gl-desktop") => "linux-opengl",
        Ok("vulkan") if cfg!(target_os = "android") => "android-vulkan",
        Ok("vulkan") => "linux-vulkan",
        Ok("d3d12") => "windows-d3d12",
        _ if cfg!(windows) => "windows-wgpu",
        _ => "linux-wgpu",
    };
    render_test::package_dir(env!("CARGO_MANIFEST_DIR")).join(format!("manifests/{name}.json"))
}

/// The arguments of a run of the suites named `name`.
pub(crate) fn arguments(name: &str) -> Arguments {
    let output = render_test::test_output_dir(env!("CARGO_TARGET_TMPDIR")).join(name);
    let mut arguments = Arguments::new(manifest(), output);
    arguments.jobs = std::env::var("MLN_RENDER_TEST_JOBS").map_or(0, |jobs| jobs.parse().expect("a number of jobs"));
    arguments.worker_program = Some(PathBuf::from(env!("CARGO_BIN_EXE_render-test")));
    arguments
}

pub(crate) fn run(arguments: &Arguments, factory: Option<MapFactory>) -> RunResult {
    render_test::run(arguments, factory).unwrap()
}
