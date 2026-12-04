//! Raw C ABI declarations for `base.h`, `registry.h`, `plugin_layer.h`,
//! `plugin_source.h`, `plugin_expression.h`, and `plugin_projection.h`, and
//! the types they use, generated from `ffi/c/include/maplibre_native_c/` by
//! tools/c-abi-gen (`mise run generate:c-abi`).

mod generated {
    // An allow, not an expect: which lints the generated code trips changes
    // with the headers and the build's target.
    #![allow(
        non_camel_case_types,
        non_snake_case,
        non_upper_case_globals,
        clippy::all,
        clippy::pedantic,
        reason = "tools/c-abi-gen declares the C headers' items, with C's names and docs"
    )]
    include!("sys/generated.rs");
}

pub use generated::*;

/// `MLN_HANDLE_NULL`, whose cast bindgen can't evaluate.
pub const MLN_HANDLE_NULL: u64 = 0;

impl mln_buffer_view {
    #[inline]
    #[must_use]
    pub const fn empty() -> Self {
        Self { data: core::ptr::null(), size: 0 }
    }

    #[inline]
    #[must_use]
    pub const fn from_bytes(bytes: &[u8]) -> Self {
        Self { data: bytes.as_ptr().cast(), size: bytes.len() }
    }

    #[inline]
    #[must_use]
    pub const fn from_str(text: &str) -> Self {
        Self::from_bytes(text.as_bytes())
    }
}
