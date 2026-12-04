//! `base.h`: what the library reports about itself.

use crate::generated::types::{MLN_C_VERSION, mln_render_backend_flags};

/// `mln_c_version()`: the API epoch of the headers this library implements.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_c_version() -> u32 {
    MLN_C_VERSION
}

/// `mln_supported_render_backend_mask()`: the backends that
/// `mln_gpu_device_create()` makes devices of on this platform.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_supported_render_backend_mask() -> mln_render_backend_flags {
    crate::gpu_device::supported_backend_mask()
}

/// `mln_clock_now_ns()`: current monotonic timestamp in nanoseconds on the
/// same epoch as plugin `mln_plugin_frame_info.time_point_ns`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_clock_now_ns() -> i64 {
    mln_style::time::clock_now_ns()
}
