//! `binding_support.h`: what the bindings of maplibre-native-ffi use to tie a
//! handle's life to a host runtime's garbage collector, and to wake a Dart
//! isolate.

use core::ffi::c_void;

use crate::error::Error;
use crate::generated::types::{mln_diagnostic, mln_render_abandon_result, mln_render_session, mln_status, mln_wake};
use crate::handles::{self, HandleKind};
use crate::{
    abi, acquired_frame, delivery, gesture, gpu_device, log_target, map, projection, render_session, resources,
    runtime, style_expression, transforms,
};

/// A finalizer token: the owned handle that a host's finalizer disposes of.
struct OwnerToken {
    handle: u64,
}

/// `mln_binding_owner_token_create()`. The allocation can't fail: running out
/// of memory aborts the process.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_binding_owner_token_create(handle: u64) -> *mut c_void {
    Box::into_raw(Box::new(OwnerToken { handle })).cast()
}

/// `mln_binding_owner_token_destroy()`.
///
/// # Safety
///
/// `token` is null, or a token from [`mln_binding_owner_token_create`] that
/// wasn't destroyed or finalized.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_binding_owner_token_destroy(token: *mut c_void) {
    // SAFETY: the caller's contract.
    let token = unsafe { take(token) };
    crate::export::catch_and_log(|| drop(token));
}

/// `mln_binding_owner_finalize()`.
///
/// # Safety
///
/// As for [`mln_binding_owner_token_destroy`].
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_binding_owner_finalize(token: *mut c_void) {
    // SAFETY: the caller's contract.
    let Some(token) = (unsafe { take(token) }) else { return };
    let mut disposed = Ok(());
    crate::export::catch_and_log(|| disposed = dispose_owner(token.handle));
    if let Err(error) = disposed {
        tracing::error!(
            target: log_target::GENERAL,
            handle = token.handle,
            status = error.status(),
            error = error.message(),
            "owner finalization failed"
        );
    }
}

/// The token behind `token`, which the caller owns from here on.
///
/// # Safety
///
/// As for [`mln_binding_owner_token_destroy`].
unsafe fn take(token: *mut c_void) -> Option<Box<OwnerToken>> {
    // SAFETY: the caller's contract: a non-null token came from
    // `Box::into_raw` in `mln_binding_owner_token_create`.
    (!token.is_null()).then(|| unsafe { Box::from_raw(token.cast::<OwnerToken>()) })
}

/// Disposes of the object that `handle` owns, of whichever kind. A host's
/// finalizers can run while the process exits, after the host's graphics
/// objects are gone, so a render session keeps its graphics objects.
fn dispose_owner(handle: u64) -> Result<(), Error> {
    let Some(kind) = HandleKind::of(handle) else {
        return Err(Error::invalid_argument(format!("{handle:#x} is not a handle that owns an object")));
    };
    match kind {
        HandleKind::Runtime => runtime::dispose(handle),
        HandleKind::Map => map::dispose(handle),
        HandleKind::MapProjection => projection::release(handle),
        HandleKind::RenderSession => render_session::dispose_keeping_graphics(handle),
        HandleKind::ResourceRequest => resources::release(handle),
        HandleKind::ResourceTransformRequest => transforms::release(handle),
        HandleKind::RenderFrameBatch => render_session::release_batch(handle),
        HandleKind::DeliveryQueue => delivery::release(handle),
        HandleKind::StyleExpression => style_expression::release(handle),
        HandleKind::GpuDevice => gpu_device::release(handle),
        HandleKind::GestureRecognizer => gesture::release(handle),
        HandleKind::RegistryBuilder => crate::registry::release_builder(handle),
        HandleKind::Registry => crate::registry::release(handle),
        HandleKind::PluginProgram => crate::plugin_layer::program::release(handle),
        HandleKind::TileRequest => crate::plugin_source::release_request(handle),
        HandleKind::AcquiredFrame => acquired_frame::discard(handle),
    }
}

/// `mln_binding_render_session_abandon_at_exit()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_binding_render_session_abandon_at_exit(
    session: mln_render_session,
    out_result: *mut mln_render_abandon_result,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_result), {
        // Checked before the abandon, which can't be undone.
        // SAFETY: the caller's contract.
        unsafe { abi::write_sized(out_result, &render_session::abandon_result(0)) }?;
        let kept = render_session::abandon_keeping_graphics(session)?;
        // SAFETY: the caller's contract, which the write above checked.
        unsafe { abi::write_sized(out_result, &render_session::abandon_result(kept)) }?;
        Ok(())
    })
}

/// The integer message of Dart's native API, version 2: a `Dart_CObject` of
/// type `Dart_CObject_kInt64`. The union's size is the whole value union's,
/// whose largest member is five words.
#[repr(C)]
struct DartIntegerMessage {
    kind: i32,
    value: DartValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
union DartValue {
    as_int64: i64,
    _reserved: [usize; 5],
}

/// `Dart_CObject_kInt64`.
const DART_INT64: i32 = 3;

/// `Dart_PostCObject`: posts a message to a port, and returns whether the
/// port took it.
type DartPost = unsafe extern "C" fn(port: i64, message: *mut DartIntegerMessage) -> bool;

/// A Dart wake's user data: where it posts.
struct DartPort {
    post: DartPost,
    port: i64,
}

impl DartPort {
    fn notify(&self, value: i64) {
        let mut message = DartIntegerMessage { kind: DART_INT64, value: DartValue { as_int64: value } };
        // SAFETY: `post` is `NativeApi.postCObject`, which the creator passed
        // and which lives as long as the process, and the message is a valid
        // integer message for the call. A closed port only drops it.
        let _ = unsafe { (self.post)(self.port, &raw mut message) };
    }
}

/// The wake's callback: posts 0.
unsafe extern "C" fn dart_wake(user_data: *mut c_void) {
    // SAFETY: the wake's user data, a live `DartPort` until its release.
    unsafe { &*user_data.cast::<DartPort>() }.notify(0);
}

/// The wake's release: posts 1, then frees the user data.
unsafe extern "C" fn dart_wake_release(user_data: *mut c_void) {
    // SAFETY: the wake's user data, which `mln_binding_dart_wake_create`
    // made with `Box::into_raw` and which the library releases once.
    let port = unsafe { Box::from_raw(user_data.cast::<DartPort>()) };
    port.notify(1);
}

/// `mln_binding_dart_wake_create()`.
///
/// # Safety
///
/// `post_cobject` is null or Dart's `NativeApi.postCObject`, and each other
/// pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_binding_dart_wake_create(
    post_cobject: *mut c_void,
    port: i64,
    out_wake: *mut mln_wake,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(post_cobject, out_wake), {
        if port == 0 {
            return Err(Error::invalid_argument("port must not be zero"));
        }
        // SAFETY: the caller's contract: a non-null `post_cobject` is the
        // address of a function of `DartPost`'s signature.
        let post = unsafe { core::mem::transmute::<*mut c_void, DartPost>(post_cobject) };
        let user_data = Box::into_raw(Box::new(DartPort { post, port }));
        let wake = mln_wake {
            callback: Some(dart_wake),
            user_data: user_data.cast(),
            release_user_data: Some(dart_wake_release),
            queue: handles::NULL,
        };
        // SAFETY: the caller's contract.
        unsafe { out_wake.write(wake) };
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acquired_frame::{mln_acquired_frame_get_result, mln_render_session_acquire_frame};
    use crate::generated::types::{
        MLN_FRAME_DEMAND_FORCE, MLN_RENDER_ABANDON_DISPOSITION_QUARANTINED, MLN_RENDER_RESULT_RENDERED,
        MLN_RENDER_TARGET_KIND_EXPORTED_RING, MLN_STATUS_INVALID_ARGUMENT, MLN_STATUS_INVALID_STATE, MLN_STATUS_OK,
        mln_acquired_frame, mln_dma_buf_format, mln_exported_ring_target, mln_gpu_device_capabilities,
        mln_gpu_device_options, mln_logical_size, mln_map, mln_render_frame_result, mln_render_target,
        mln_render_target_data, mln_runtime,
    };
    use crate::gpu_device::{mln_gpu_device_create, mln_gpu_device_get_capabilities, mln_gpu_device_release};
    use crate::map::tests::{create_map, options, release_map};
    use crate::render_session::abandon_result;
    use crate::render_session::tests::{attach_options, demand, release_session, sized, snapshot, wait_for_result};
    use crate::render_target::mln_map_attach;
    use crate::runtime::tests::{Waiter, create, release};

    const NO_DIAGNOSTIC: *mut mln_diagnostic = core::ptr::null_mut();

    /// An exported-ring session with one acquired frame, or `None` when the
    /// default GPU device exports no ring image kind on this machine.
    fn acquired_exported_frame() -> Option<(mln_runtime, mln_map, mln_render_session, mln_acquired_frame)> {
        let device_options = sized::<mln_gpu_device_options>();
        let mut device = 0;
        // SAFETY: local arguments.
        if unsafe { mln_gpu_device_create(&raw const device_options, &raw mut device, NO_DIAGNOSTIC) } != MLN_STATUS_OK
        {
            return None;
        }
        let mut capabilities = sized::<mln_gpu_device_capabilities>();
        // SAFETY: local arguments.
        let status = unsafe { mln_gpu_device_get_capabilities(device, &raw mut capabilities, NO_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        if capabilities.export_kinds == 0 {
            mln_gpu_device_release(device);
            return None;
        }
        let runtime = create();
        let map = create_map(runtime, &options(1.0));
        let dma_buf_formats = [mln_dma_buf_format { fourcc: u32::from_le_bytes(*b"AB24"), modifier: 0 }];
        let ring = mln_exported_ring_target {
            logical_size: mln_logical_size { width: 16, height: 16 },
            texture_count: 2,
            export_kinds: capabilities.export_kinds,
            dma_buf_formats: dma_buf_formats.as_ptr(),
            dma_buf_format_count: dma_buf_formats.len(),
            android_hardware_buffer_usage: 0,
        };
        let target = mln_render_target {
            kind: MLN_RENDER_TARGET_KIND_EXPORTED_RING,
            data: mln_render_target_data { exported_ring: ring },
            ..sized()
        };
        let (mut session, attached, attach) = (0, Waiter::new(), attach_options());
        // SAFETY: local arguments.
        let status = unsafe {
            mln_map_attach(
                map,
                &raw const target,
                device,
                &raw const attach,
                &raw mut session,
                &raw const attached.descriptor,
                NO_DIAGNOSTIC,
            )
        };
        mln_gpu_device_release(device);
        assert_eq!((status, attached.status()), (MLN_STATUS_OK, MLN_STATUS_OK));
        assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, 1), MLN_STATUS_OK);
        assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);
        let mut frame = 0;
        // SAFETY: local output.
        assert_eq!(unsafe { mln_render_session_acquire_frame(session, &raw mut frame, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_ne!(frame, handles::NULL);
        Some((runtime, map, session, frame))
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn the_integer_message_has_dart_s_layout() {
        assert_eq!(core::mem::offset_of!(DartIntegerMessage, value), 8);
        assert_eq!(size_of::<DartIntegerMessage>(), 48);
    }

    #[test]
    fn finalization_rejects_handles_that_own_nothing() {
        assert_eq!(dispose_owner(handles::NULL).unwrap_err().status(), MLN_STATUS_INVALID_ARGUMENT);
        assert_eq!(dispose_owner(0xFF00_0000_0000_0001).unwrap_err().status(), MLN_STATUS_INVALID_ARGUMENT);
        let frame = (HandleKind::AcquiredFrame as u64) << 56 | 1;
        let error = dispose_owner(frame).unwrap_err();
        assert!(error.message().contains("mln_acquired_frame"), "{error}");
    }

    #[test]
    fn abandon_at_exit_keeps_a_rendered_sessions_graphics() {
        let (runtime, map, session) = render_session::tests::rendered_session();
        let mut result = abandon_result(0);
        // SAFETY: each pointer is null or to a local.
        unsafe {
            let status = mln_binding_render_session_abandon_at_exit(session, core::ptr::null_mut(), NO_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            let status = mln_binding_render_session_abandon_at_exit(session, &raw mut result, NO_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_OK);
        }
        assert_eq!(
            (result.disposition, result.quarantined_resource_count),
            (MLN_RENDER_ABANDON_DISPOSITION_QUARANTINED, 2)
        );
        // SAFETY: as above.
        let again = unsafe { mln_binding_render_session_abandon_at_exit(session, &raw mut result, NO_DIAGNOSTIC) };
        assert_eq!(again, MLN_STATUS_INVALID_STATE);
        release_session(session);
        release_map(map);
        release(runtime);
    }

    #[test]
    fn a_finalized_session_is_released_and_frees_its_map() {
        let (runtime, map, session) = render_session::tests::rendered_session();
        // SAFETY: a token from `mln_binding_owner_token_create`, used once.
        unsafe { mln_binding_owner_finalize(mln_binding_owner_token_create(session)) };
        assert_eq!(snapshot(session).unwrap_err(), MLN_STATUS_INVALID_STATE);
        release_map(map);
        release(runtime);
    }

    #[test]
    fn a_finalized_acquired_frame_is_discarded_before_or_after_its_session() {
        for session_first in [false, true] {
            let Some((runtime, map, session, frame)) = acquired_exported_frame() else {
                return;
            };
            assert_eq!(snapshot(session).unwrap().acquired_frame_count, 1);
            if session_first {
                // SAFETY: a token from `mln_binding_owner_token_create`, used once.
                unsafe { mln_binding_owner_finalize(mln_binding_owner_token_create(session)) };
                assert_eq!(snapshot(session).unwrap_err(), MLN_STATUS_INVALID_STATE);
            }
            // SAFETY: a token from `mln_binding_owner_token_create`, used once.
            unsafe { mln_binding_owner_finalize(mln_binding_owner_token_create(frame)) };
            let mut result = sized::<mln_render_frame_result>();
            // SAFETY: local output; `frame` was discarded and retired.
            assert_eq!(
                unsafe { mln_acquired_frame_get_result(frame, &raw mut result, NO_DIAGNOSTIC) },
                MLN_STATUS_INVALID_STATE
            );
            if !session_first {
                assert_eq!(snapshot(session).unwrap().acquired_frame_count, 0);
                release_session(session);
            }
            release_map(map);
            release(runtime);
        }
    }
}
