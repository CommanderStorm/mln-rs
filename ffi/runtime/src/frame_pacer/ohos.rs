//! The pacer's source on `OpenHarmony`: an `OH_NativeVSync` of its own.

/// The `OH_NativeVSync` calls back on a thread that it creates, so a request
/// can come from any thread and needs no event loop of the host's. A request
/// can't be cancelled, and its callback can run while the source drops or
/// after, so the callback's data is the source's key in [`SOURCES`] rather
/// than a pointer: a callback that outlives its source finds nothing there.
/// The source's drop can then destroy the `OH_NativeVSync` at once, so a pacer
/// that a host dropped leaves no work for the vsync's thread.
#[cfg(target_env = "ohos")]
pub(super) mod native_vsync {
    use core::ffi::{c_char, c_int, c_longlong, c_uint, c_void};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use mln_style::error::Error;
    use parking_lot::Mutex;

    use crate::frame_pacer::{Limit, VsyncSource, Vsyncs, catch_callback};

    #[repr(C)]
    struct OH_NativeVSync {
        _opaque: [u8; 0],
    }

    type FrameCallback = unsafe extern "C" fn(timestamp: c_longlong, data: *mut c_void);

    #[link(name = "native_vsync")]
    unsafe extern "C" {
        fn OH_NativeVSync_Create(name: *const c_char, length: c_uint) -> *mut OH_NativeVSync;
        fn OH_NativeVSync_Destroy(vsync: *mut OH_NativeVSync);
        fn OH_NativeVSync_RequestFrame(vsync: *mut OH_NativeVSync, callback: FrameCallback, data: *mut c_void)
        -> c_int;
    }

    /// Where each live source reports its refreshes, by its key.
    static SOURCES: Mutex<BTreeMap<usize, Vsyncs>> = Mutex::new(BTreeMap::new());
    /// The next source's key. Keys start at one and aren't used again, so a
    /// late callback can't reach a later source.
    static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);

    /// The `OH_NativeVSync`'s callback, whose data is its source's key. The
    /// timestamp is in nanoseconds on `CLOCK_MONOTONIC`.
    unsafe extern "C" fn on_frame(timestamp: c_longlong, data: *mut c_void) {
        catch_callback((), || {
            let vsyncs = SOURCES.lock().get(&data.addr()).cloned();
            if let Some(vsyncs) = vsyncs {
                vsyncs.vsync(Duration::from_nanos(timestamp.max(0) as u64));
            }
        });
    }

    /// A pacer's `OH_NativeVSync`.
    pub(crate) struct NativeVsyncSource {
        vsync: *mut OH_NativeVSync,
        key: usize,
    }

    // SAFETY: `OH_NativeVSync_RequestFrame()` may be called on any thread,
    // and the source destroys the native VSync once, when it drops.
    unsafe impl Send for NativeVsyncSource {}
    // SAFETY: as for `Send`.
    unsafe impl Sync for NativeVsyncSource {}

    impl NativeVsyncSource {
        pub(crate) fn new(vsyncs: Vsyncs, _limit: Option<Limit>) -> Result<Self, Error> {
            const NAME: &str = "mln-rs";
            // SAFETY: a name of `NAME.len()` bytes.
            let vsync = unsafe { OH_NativeVSync_Create(NAME.as_ptr().cast(), NAME.len() as c_uint) };
            if vsync.is_null() {
                return Err(Error::failed("the frame pacer could not create an OH_NativeVSync"));
            }
            let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
            SOURCES.lock().insert(key, vsyncs);
            Ok(Self { vsync, key })
        }
    }

    impl Drop for NativeVsyncSource {
        fn drop(&mut self) {
            SOURCES.lock().remove(&self.key);
            // SAFETY: the source's own native VSync, which nothing requests a
            // frame of now. A callback of it that still runs uses none of it.
            unsafe { OH_NativeVSync_Destroy(self.vsync) };
        }
    }

    impl VsyncSource for NativeVsyncSource {
        fn schedule(&self) {
            // A request fails only when the process loses its connection to
            // the render service, which leaves no vsyncs to pace with.
            // SAFETY: the source's native VSync, and a callback that takes
            // its data as a key.
            unsafe { OH_NativeVSync_RequestFrame(self.vsync, on_frame, core::ptr::without_provenance_mut(self.key)) };
        }
    }
}

#[cfg(test)]
#[cfg(target_env = "ohos")]
mod tests {
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use crate::frame_pacer::{FramePacer, RefreshWaiter};

    #[test]
    fn a_native_vsync_calls_back_at_vsyncs() {
        let pacer = FramePacer::new(None).unwrap();
        let (sender, refreshes) = mpsc::channel();
        let waiter: Arc<dyn RefreshWaiter> = Arc::new(move |time| {
            let _ = sender.send(time);
        });
        let mut last = Duration::ZERO;
        for _ in 0..3 {
            pacer.request(&waiter);
            let time = refreshes.recv().expect("the pacer calls back");
            assert!(time > last);
            last = time;
        }
    }
}
