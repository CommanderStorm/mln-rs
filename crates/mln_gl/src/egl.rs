// The EGL library, which the share groups (device.rs) and the
// window targets (surface_target.rs) make their contexts with. It is loaded
// at run time, once per successful image, so builds need no system development
// packages and a failed probe before a host loads ANGLE does not poison later
// calls.

#[cfg(not(all(target_vendor = "apple", not(target_os = "macos"))))]
use std::ffi::c_void;

use khronos_egl as egl;
use parking_lot::Mutex;

pub(crate) type Egl = egl::DynamicInstance<egl::EGL1_4>;

#[cfg_attr(
    all(target_vendor = "apple", not(target_os = "macos")),
    expect(dead_code, reason = "non-macOS Apple targets have no OpenGL/EGL")
)]
struct Cached(&'static Egl);

// SAFETY: the library's functions may be called from any thread; EGL keeps
// what is current per thread.
unsafe impl Send for Cached {}
// SAFETY: as above.
unsafe impl Sync for Cached {}

/// The process's default EGL library, or why it couldn't be loaded.
/// Failures are not cached so a host that loads ANGLE later succeeds.
#[cfg_attr(
    all(target_vendor = "apple", not(target_os = "macos")),
    expect(dead_code, reason = "non-macOS Apple targets have no OpenGL/EGL")
)]
pub(crate) fn library() -> Result<&'static Egl, String> {
    static LIBRARY: Mutex<Option<Cached>> = Mutex::new(None);
    let mut cached = LIBRARY.lock();
    if let Some(egl) = cached.as_ref() {
        return Ok(egl.0);
    }
    let egl = load_egl()?;
    *cached = Some(Cached(egl));
    Ok(egl)
}

/// The EGL library defining the host's `get_proc_address` entry point when
/// non-null and resolvable to a loaded EGL image, otherwise [`library`].
#[cfg(not(all(target_vendor = "apple", not(target_os = "macos"))))]
pub(crate) fn from_proc_address(get_proc_address: *mut c_void) -> Result<&'static Egl, String> {
    #[cfg(all(unix, not(all(target_vendor = "apple", not(target_os = "macos")))))]
    if !get_proc_address.is_null()
        && let Some(egl) = load_from_symbol(get_proc_address)
    {
        return Ok(egl);
    }
    #[cfg(not(all(unix, not(all(target_vendor = "apple", not(target_os = "macos"))))))]
    let _ = get_proc_address;
    library()
}

/// Resolves the DSO defining `symbol` with `dladdr` and loads its EGL entry
/// points, caching each distinct path once.
#[cfg(all(unix, not(all(target_vendor = "apple", not(target_os = "macos")))))]
fn load_from_symbol(symbol: *const c_void) -> Option<&'static Egl> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::PathBuf;

    let mut info = std::mem::MaybeUninit::<libc::Dl_info>::zeroed();
    // SAFETY: `dladdr` inspects the loaded image containing `symbol` without
    // modifying memory outside `info`.
    if unsafe { libc::dladdr(symbol, info.as_mut_ptr()) } == 0 {
        return None;
    }
    // SAFETY: `dladdr` succeeded and initialized `info`.
    let fname = unsafe { info.assume_init() }.dli_fname;
    if fname.is_null() {
        return None;
    }
    // SAFETY: `dli_fname` is a non-null NUL-terminated path from `dladdr`.
    let path = PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr(fname) }.to_bytes()));
    load_path(path).ok()
}

/// Loads an EGL library by path, caching each distinct path once on success.
#[cfg(all(unix, not(all(target_vendor = "apple", not(target_os = "macos")))))]
fn load_path(path: std::path::PathBuf) -> Result<&'static Egl, String> {
    use std::path::PathBuf;

    use mln_gfx::util_hash::HashMap;

    static BY_PATH: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);
    let mut map = BY_PATH.lock();
    let entries = map.get_or_insert_with(HashMap::default);
    if let Some(egl) = entries.get(&path) {
        return Ok(egl.0);
    }
    // SAFETY: loading an EGL library runs its initializers, which a conforming
    // EGL library lets any process do.
    let egl = unsafe { Egl::load_required_from_filename(&path) }
        .map_err(|e| format!("Failed to load EGL from {}: {e}", path.display()))?;
    let leaked: &'static Egl = Box::leak(Box::new(egl));
    entries.insert(path, Cached(leaked));
    Ok(leaked)
}

#[cfg(not(target_os = "macos"))]
fn load_egl() -> Result<&'static Egl, String> {
    // SAFETY: loading the system's EGL runs its initializers, which a
    // conforming library lets any process do.
    let egl = unsafe { Egl::load_required() }.map_err(|e| format!("Failed to load EGL: {e}"))?;
    Ok(Box::leak(Box::new(egl)))
}

#[cfg(target_os = "macos")]
fn load_egl() -> Result<&'static Egl, String> {
    use std::path::PathBuf;

    if let Some(path) = std::env::var_os("MLN_EGL_LIBRARY").filter(|path| !path.is_empty()) {
        return load_path(PathBuf::from(path));
    }

    // If the host already linked or globally opened `libEGL.dylib`, reopen its
    // exact image via `dladdr` so handles match even outside default search
    // paths.
    // SAFETY: `dlsym(RTLD_DEFAULT, ...)` is a thread-safe symbol lookup.
    let global = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"eglGetProcAddress".as_ptr()) };
    if !global.is_null()
        && let Some(egl) = load_from_symbol(global)
    {
        return Ok(egl);
    }

    // SAFETY: loading ANGLE's `libEGL.dylib` runs its initializers, which a
    // conforming EGL library lets any process do.
    let egl =
        unsafe { Egl::load_required_from_filename("libEGL.dylib") }.map_err(|e| format!("Failed to load EGL: {e}"))?;
    Ok(Box::leak(Box::new(egl)))
}
