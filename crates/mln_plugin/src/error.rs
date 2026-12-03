//! Status codes and diagnostic errors returned by the MapLibre Native C ABI.

use core::ffi::CStr;
use core::fmt;

use crate::sys;

/// Status code returned by C ABI host calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    InvalidArgument,
    InvalidState,
    WrongThread,
    Unsupported,
    NativeError,
    Cancelled,
    Busy,
    TargetLost,
    NotFound,
    AlreadyExists,
    Other(i32),
}

impl Status {
    #[must_use]
    pub fn from_raw(code: sys::mln_status) -> Self {
        match code {
            sys::MLN_STATUS_INVALID_ARGUMENT => Self::InvalidArgument,
            sys::MLN_STATUS_INVALID_STATE => Self::InvalidState,
            sys::MLN_STATUS_WRONG_THREAD => Self::WrongThread,
            sys::MLN_STATUS_UNSUPPORTED => Self::Unsupported,
            sys::MLN_STATUS_NATIVE_ERROR => Self::NativeError,
            sys::MLN_STATUS_CANCELLED => Self::Cancelled,
            sys::MLN_STATUS_BUSY => Self::Busy,
            sys::MLN_STATUS_TARGET_LOST => Self::TargetLost,
            sys::MLN_STATUS_NOT_FOUND => Self::NotFound,
            sys::MLN_STATUS_ALREADY_EXISTS => Self::AlreadyExists,
            other => Self::Other(other),
        }
    }

    #[must_use]
    pub fn to_raw(self) -> sys::mln_status {
        match self {
            Self::InvalidArgument => sys::MLN_STATUS_INVALID_ARGUMENT,
            Self::InvalidState => sys::MLN_STATUS_INVALID_STATE,
            Self::WrongThread => sys::MLN_STATUS_WRONG_THREAD,
            Self::Unsupported => sys::MLN_STATUS_UNSUPPORTED,
            Self::NativeError => sys::MLN_STATUS_NATIVE_ERROR,
            Self::Cancelled => sys::MLN_STATUS_CANCELLED,
            Self::Busy => sys::MLN_STATUS_BUSY,
            Self::TargetLost => sys::MLN_STATUS_TARGET_LOST,
            Self::NotFound => sys::MLN_STATUS_NOT_FOUND,
            Self::AlreadyExists => sys::MLN_STATUS_ALREADY_EXISTS,
            Self::Other(code) => code,
        }
    }
}

/// Error returned by C ABI plugin calls, with an optional diagnostic message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub status: Status,
    pub message: String,
}

impl Error {
    #[must_use]
    pub fn new(status: Status, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }

    #[must_use]
    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(Status::InvalidArgument, message)
    }

    #[must_use]
    pub fn native(message: impl Into<String>) -> Self {
        Self::new(Status::NativeError, message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.message.is_empty() {
            write!(f, "{:?}", self.status)
        } else {
            write!(f, "{:?}: {}", self.status, self.message)
        }
    }
}

impl std::error::Error for Error {}

/// Result alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn new_diagnostic() -> sys::mln_diagnostic {
    sys::mln_diagnostic { size: size_of::<sys::mln_diagnostic>() as u32, message: [0; 4096] }
}

pub(crate) fn check_status(status: sys::mln_status) -> Result<()> {
    if status == sys::MLN_STATUS_OK { Ok(()) } else { Err(Error::new(Status::from_raw(status), String::new())) }
}

pub(crate) fn check_diagnostic(status: sys::mln_status, diag: &sys::mln_diagnostic) -> Result<()> {
    if status == sys::MLN_STATUS_OK {
        return Ok(());
    }
    // SAFETY: `mln_diagnostic.message` is NUL-terminated by the C library on error
    // and zero-initialized by `new_diagnostic`.
    let msg = unsafe { CStr::from_ptr(diag.message.as_ptr()) }.to_string_lossy().into_owned();
    Err(Error::new(Status::from_raw(status), msg))
}
