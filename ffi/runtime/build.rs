//! Sets cfg aliases for the backends available on the target platform and
//! enabled by this crate's Cargo features.
//!
//! - `has_metal`: Metal, on Apple platforms.
//! - `has_vulkan`: Vulkan, everywhere except non-macOS Apple platforms and wasm.
//! - `has_d3d12`: D3D12, on Windows.
//! - `has_native_webgpu`: WebGPU (wgpu) outside wasm.
//! - `has_wasm_webgpu`: WebGPU in the browser (wasm).
//! - `has_native_gl`: OpenGL (EGL / WGL) outside wasm.
//! - `has_webgl`: WebGL2 in the browser (wasm).
//! - `has_gl_device`: OpenGL device creation (EGL / WGL; excludes non-macOS
//!   Apple platforms and wasm).
//! - `has_gl_window`: OpenGL window surfaces and overlays (Windows and
//!   non-Apple Unix).
//! - `has_gl_exported`: OpenGL exported rings (non-Apple Unix).
//! - `has_cache_database`: the SQLite cache database, with the ambient cache
//!   and offline regions (the `sqlite-cache` feature, outside wasm).
//! - `has_memory_cache`: the ambient cache in memory, without the cache
//!   database (the `memory-cache` feature without `sqlite-cache`, outside wasm).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");

    let feature = |name: &str| std::env::var_os(format!("CARGO_FEATURE_{}", name.to_uppercase())).is_some();
    let cfg = |name: &str| std::env::var(format!("CARGO_CFG_{}", name.to_uppercase())).unwrap_or_default();

    let family = cfg("target_family");
    let families: Vec<&str> = family.split(',').collect();
    let apple = cfg("target_vendor") == "apple";
    let macos = cfg("target_os") == "macos";
    let wasm = families.contains(&"wasm");
    let windows = families.contains(&"windows");
    let unix = families.contains(&"unix");

    let non_mobile_apple = !apple || macos;

    println!(
        "cargo::rustc-check-cfg=cfg(\
            has_metal, \
            has_vulkan, \
            has_d3d12, \
            has_native_webgpu, \
            has_wasm_webgpu, \
            has_native_gl, \
            has_webgl, \
            has_gl_device, \
            has_gl_window, \
            has_gl_exported, \
            has_cache_database, \
            has_memory_cache\
        )"
    );

    if feature("metal") && apple {
        println!("cargo::rustc-cfg=has_metal");
    }
    if feature("vulkan") && non_mobile_apple && !wasm {
        println!("cargo::rustc-cfg=has_vulkan");
    }
    if feature("d3d12") && windows {
        println!("cargo::rustc-cfg=has_d3d12");
    }
    if feature("webgpu") && !wasm {
        println!("cargo::rustc-cfg=has_native_webgpu");
    }
    if feature("webgpu") && wasm {
        println!("cargo::rustc-cfg=has_wasm_webgpu");
    }
    if feature("gl") && !wasm {
        println!("cargo::rustc-cfg=has_native_gl");
    }
    if feature("gl") && wasm {
        println!("cargo::rustc-cfg=has_webgl");
    }
    if feature("gl") && non_mobile_apple && !wasm {
        println!("cargo::rustc-cfg=has_gl_device");
    }
    if feature("gl") && (windows || (unix && !apple)) {
        println!("cargo::rustc-cfg=has_gl_window");
    }
    if feature("gl") && unix && !apple {
        println!("cargo::rustc-cfg=has_gl_exported");
    }
    if feature("sqlite_cache") && !wasm {
        println!("cargo::rustc-cfg=has_cache_database");
    }
    if feature("memory_cache") && !feature("sqlite_cache") && !wasm {
        println!("cargo::rustc-cfg=has_memory_cache");
    }
}
