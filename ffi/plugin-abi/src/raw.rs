//! `#[repr(C)]` native transport ABI definitions matching `maplibre_plugin_abi.h`
//! and `maplibre_native_c/base.h`.
//!
//! Pure type declarations with zero `unsafe` blocks; callers (`ffi/c` and
//! `ffi/plugin-c`) perform FFI boundary conversions in their own FFI modules.

use core::ffi::{c_char, c_void};

/// `MLN_DIAGNOSTIC_MESSAGE_CAPACITY` from `maplibre_native_c/base.h`.
pub const DIAGNOSTIC_MESSAGE_CAPACITY: usize = 4096;

/// `mln_status` (`int32_t`) from `maplibre_native_c/base.h`.
pub type Status = i32;

pub const STATUS_OK: Status = 0;
pub const STATUS_INVALID_ARGUMENT: Status = -1;
pub const STATUS_INVALID_STATE: Status = -2;
pub const STATUS_WRONG_THREAD: Status = -3;
pub const STATUS_UNSUPPORTED: Status = -4;
pub const STATUS_NATIVE_ERROR: Status = -5;
pub const STATUS_CANCELLED: Status = -6;
pub const STATUS_BUSY: Status = -7;
pub const STATUS_TARGET_LOST: Status = -8;
pub const STATUS_NOT_FOUND: Status = -10;
pub const STATUS_ALREADY_EXISTS: Status = -11;

/// `mln_buffer_view` from `maplibre_native_c/base.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BufferView {
    pub data: *const c_void,
    pub size: usize,
}

impl BufferView {
    pub const EMPTY: Self = Self { data: core::ptr::null(), size: 0 };

    #[must_use]
    pub const fn from_slice(bytes: &[u8]) -> Self {
        if bytes.is_empty() { Self::EMPTY } else { Self { data: bytes.as_ptr().cast(), size: bytes.len() } }
    }
}

/// `mln_diagnostic` from `maplibre_native_c/base.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Diagnostic {
    pub size: u32,
    pub message: [c_char; DIAGNOSTIC_MESSAGE_CAPACITY],
}

impl Default for Diagnostic {
    fn default() -> Self {
        Self::new()
    }
}

impl Diagnostic {
    #[must_use]
    pub const fn new() -> Self {
        Self { size: size_of::<Self>() as u32, message: [0; DIAGNOSTIC_MESSAGE_CAPACITY] }
    }
}

/// `mln_user_data_release` from `maplibre_native_c/base.h`.
pub type UserDataReleaseFn = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

/// `mln_plugin_reply_writer::write` callback.
pub type ReplyWriteFn =
    Option<unsafe extern "C" fn(context: *mut c_void, reply: BufferView, payload: BufferView) -> Status>;

/// `mln_plugin_reply_writer` from `maplibre_plugin_abi.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ReplyWriter {
    pub context: *mut c_void,
    pub write: ReplyWriteFn,
}

/// `mln_plugin_host_call_fn` from `maplibre_plugin_abi.h`.
pub type HostCallFn = Option<
    unsafe extern "C" fn(
        host_context: *mut c_void,
        opcode: u32,
        handle: u64,
        request: BufferView,
        payload: BufferView,
        out_reply: *const ReplyWriter,
        out_diagnostic: *mut Diagnostic,
    ) -> Status,
>;

/// `mln_plugin_host` from `maplibre_plugin_abi.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PluginHost {
    pub size: u32,
    pub abi_version: u32,
    pub context: *mut c_void,
    pub call: HostCallFn,
}

/// `mln_plugin_invoke_fn` from `maplibre_plugin_abi.h`.
pub type PluginInvokeFn = Option<
    unsafe extern "C" fn(
        plugin_data: *mut c_void,
        opcode: u32,
        handle: u64,
        request: BufferView,
        payload: BufferView,
        out_reply: *const ReplyWriter,
        out_diagnostic: *mut Diagnostic,
    ) -> Status,
>;

/// `mln_plugin_entry_fn` from `maplibre_plugin_abi.h` and `registry.h`.
pub type PluginEntryFn = Option<
    unsafe extern "C" fn(
        host: *const PluginHost,
        user_data: *mut c_void,
        config: BufferView,
        out_diagnostic: *mut Diagnostic,
    ) -> Status,
>;

/// `mln_plugin_registration_callbacks` from `maplibre_plugin_abi.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RegistrationCallbacks {
    pub size: u32,
    pub flags: u32,
    pub invoke: PluginInvokeFn,
    pub user_data: *mut c_void,
    pub release_user_data: UserDataReleaseFn,
}

/// `mln_plugin_wasm_output` from `maplibre_plugin_abi.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WasmOutput {
    pub reply_ptr: u32,
    pub reply_len: u32,
    pub payload_ptr: u32,
    pub payload_len: u32,
    pub diag_ptr: u32,
    pub diag_len: u32,
}

const _: () = assert!(size_of::<WasmOutput>() == 24);
