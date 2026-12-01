#![cfg(target_os = "macos")]
#![expect(unsafe_code, reason = "loads ANGLE directly via dlopen/EGL to test dynamic probing and host wrapping")]

// A failed OpenGL probe before ANGLE is available must not poison later
// host-context wrapping (via the host's `eglGetProcAddress`) or library-owned
// device creation once ANGLE becomes globally visible. Runs the probe sequence
// in a child process with loader environment variables cleared so the first
// probe deterministically fails and no thread calls `setenv`.

use std::ffi::{CString, OsStr, c_void};
use std::os::unix::ffi::OsStrExt as _;
use std::process::Command;
use std::ptr::NonNull;

use khronos_egl as egl;
use mln_gfx::ErrorKind;
use mln_gl::{Device, DeviceOptions, RendererBackend};

const CHILD_ANGLE_ENV: &str = "MLN_TEST_EGL_PROBE_ANGLE";

#[test]
fn failed_probe_does_not_poison_later_wrap_or_library_device() {
    if let Some(angle_path) = std::env::var_os(CHILD_ANGLE_ENV).filter(|path| !path.is_empty()) {
        run_child(&angle_path);
        return;
    }

    let Some(angle_path) = std::env::var_os("MLN_EGL_LIBRARY").filter(|path| !path.is_empty()) else {
        if std::env::var("MLN_RENDER_BACKEND").is_ok_and(|backend| backend.starts_with("gl")) {
            panic!("MLN_EGL_LIBRARY must be set for OpenGL runs on macOS");
        }
        eprintln!("skipped: MLN_EGL_LIBRARY is unset");
        return;
    };

    let angle_path = std::fs::canonicalize(&angle_path).expect("canonical ANGLE path");
    let empty_dir = tempfile::tempdir().expect("create empty working directory");

    let exe = std::env::current_exe().expect("test binary path");
    let output = Command::new(exe)
        .args(["--exact", "failed_probe_does_not_poison_later_wrap_or_library_device", "--nocapture"])
        .current_dir(empty_dir.path())
        .env_remove("MLN_EGL_LIBRARY")
        .env_remove("DYLD_LIBRARY_PATH")
        .env_remove("DYLD_FALLBACK_LIBRARY_PATH")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env(CHILD_ANGLE_ENV, &angle_path)
        .output()
        .expect("spawn child test process");
    assert!(
        output.status.success(),
        "child probe test failed ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn run_child(angle_path: &OsStr) {
    // 1. With no ANGLE on the loader path, library device creation must fail
    //    with `Unsupported` and must not cache the failure.
    let first = Device::with_options(DeviceOptions::default()).expect_err("first probe must fail without ANGLE");
    assert_eq!(first.kind, ErrorKind::Unsupported);

    // 2. Load ANGLE privately (`RTLD_LOCAL`) and wrap its context using its own
    //    `eglGetProcAddress`.
    let c_path = CString::new(angle_path.as_bytes()).expect("valid path");
    // SAFETY: valid NUL-terminated path to ANGLE's `libEGL.dylib`.
    let local_handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    assert!(!local_handle.is_null(), "dlopen({}) failed", std::path::Path::new(&angle_path).display());
    // SAFETY: `local_handle` is a live dlopen handle.
    let get_proc_address = unsafe { libc::dlsym(local_handle, c"eglGetProcAddress".as_ptr()) };
    assert!(!get_proc_address.is_null(), "libEGL.dylib lacks eglGetProcAddress");

    // SAFETY: loading ANGLE from the validated path.
    let egl =
        unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required_from_filename(angle_path) }.expect("load ANGLE");
    // SAFETY: default native display is valid on macOS ANGLE.
    let display = unsafe { egl.get_display(egl::DEFAULT_DISPLAY) }.expect("EGL display");
    egl.initialize(display).expect("eglInitialize");
    egl.bind_api(egl::OPENGL_ES_API).expect("eglBindAPI");
    let config = egl
        .choose_first_config(
            display,
            &[
                egl::RENDERABLE_TYPE,
                egl::OPENGL_ES3_BIT,
                egl::SURFACE_TYPE,
                egl::PBUFFER_BIT,
                egl::RED_SIZE,
                8,
                egl::GREEN_SIZE,
                8,
                egl::BLUE_SIZE,
                8,
                egl::ALPHA_SIZE,
                8,
                egl::NONE,
            ],
        )
        .expect("eglChooseConfig")
        .expect("GLES3 config");
    let context =
        egl.create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE]).expect("EGL context");

    // SAFETY: live display, config, context, and `eglGetProcAddress`.
    let wrapped = unsafe {
        Device::from_raw_with_proc_address(
            NonNull::new(display.as_ptr()).unwrap(),
            NonNull::new(config.as_ptr()).unwrap(),
            NonNull::new(context.as_ptr()).unwrap(),
            get_proc_address.cast::<c_void>(),
        )
    }
    .expect("wrapping host context via get_proc_address succeeds after failed probe");
    let backend = RendererBackend::new(&wrapped).expect("renderer backend on wrapped device");
    drop(backend);
    drop(wrapped);
    let _ = egl.destroy_context(display, context);

    // 3. Promote ANGLE to global visibility (`RTLD_GLOBAL`) so library-owned
    //    device creation finds it without touching the process environment.
    // SAFETY: valid NUL-terminated path to the already-loaded `libEGL.dylib`.
    let global_handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL) };
    assert!(!global_handle.is_null(), "reopening ANGLE with RTLD_GLOBAL failed");

    let owned = Device::with_options(DeviceOptions::default()).expect("library device succeeds after failed probe");
    let backend = RendererBackend::new(&owned).expect("renderer backend on library device");
    drop(backend);
}
