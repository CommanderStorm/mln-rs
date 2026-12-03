#![cfg(not(target_arch = "wasm32"))]

// A library device logs the platform it is on, and the process's first
// context logs the GPU. A test binary of its own, since a context of any
// other test would have logged the GPU first.

use mln_builtins::conformance::logs::capture;
use mln_gfx::RendererBackend as _;
use mln_gfx::gpu::Gpu as _;
use mln_gl::{Device, DeviceOptions, RendererBackend};

/// What a library device logs, by the platform it is on.
const PLATFORMS: [&str; 4] = [
    "graphics device uses an EGL platform platform=surfaceless",
    "graphics device uses an EGL platform platform=angle-metal",
    "graphics device uses an EGL platform platform=default",
    "graphics device uses WGL",
];

/// A library device, or none where there is no EGL or WGL to make one with,
/// as on macOS: the test is skipped there, unless `MLN_RENDER_BACKEND` asks
/// for OpenGL (`gl` or `gl-desktop`).
fn device(options: DeviceOptions) -> Option<Device> {
    match Device::with_options(options) {
        Ok(device) => Some(device),
        Err(error) if std::env::var("MLN_RENDER_BACKEND").is_ok_and(|backend| backend.starts_with("gl")) => {
            panic!("{error}")
        }
        Err(error) => {
            eprintln!("skipped: {error}");
            None
        }
    }
}

#[test]
fn each_device_logs_its_platform_and_the_first_context_its_gpu() {
    let (devices, records) = capture("mln_gl", || {
        let share_group = device(DeviceOptions::default())?;
        let mut devices = vec![share_group];
        // WGL makes no single context.
        if !cfg!(windows) {
            devices.push(
                Device::with_options(DeviceOptions { single_context: true, ..DeviceOptions::default() }).unwrap(),
            );
        }
        let mut renderer = String::new();
        for device in &devices {
            // A scope alone logs nothing; the first flush logs the GPU.
            let mut backend = RendererBackend::new(device).unwrap();
            drop(backend.gpu());
            backend.gpu().flush(true).unwrap();
            renderer = backend.renderer_name();
        }
        Some((devices.len(), renderer))
    });
    let Some((devices, renderer)) = devices else { return };

    let platform = records.first().map(|record| record.2.clone()).unwrap_or_default();
    assert!(PLATFORMS.contains(&platform.as_str()), "{records:?}");
    let mut expected = vec![(tracing::Level::INFO, "mln_gl::render".to_owned(), platform); devices];
    expected.push((tracing::Level::INFO, "mln_gl::general".to_owned(), format!("GPU identified renderer={renderer}")));
    assert_eq!(records, expected);
}
