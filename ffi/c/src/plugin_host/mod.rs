//! Host implementation of the memory-isolated Plugin ABI
//! (`maplibre_plugin_abi.h` and `mln_plugin_abi`).
//!
//! Both native shared/static plugins (`LIBRARY_PATH`, `ENTRY_POINT`) and
//! separately compiled WebAssembly plugins (`WEB_MODULE`) cross a single
//! opcode-based RPC boundary with zero cross-memory raw pointers.

pub(crate) mod context;
pub(crate) mod dispatch;
pub(crate) mod expression;
pub(crate) mod extension;
pub(crate) mod layer;
pub(crate) mod loader;
pub(crate) mod program;
pub(crate) mod projection;
pub(crate) mod query;
pub(crate) mod resources;
pub(crate) mod web;

use core::cell::Cell;
use core::ffi::{CStr, c_void};
use core::marker::PhantomData;
use core::mem::MaybeUninit;
use core::ops::Deref;
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Weak};

use mln_engine::MapMode;
use mln_engine::camera::View;
use mln_engine::draw::ground::GroundHeights;
use mln_engine::draw::{AfterGpu, IndexBuffer, Mesh, RenderPass, SendAfterGpu, Target, Texture, VertexBuffer};
use mln_engine::layer::binders::PaintAttributes;
use mln_engine::layer::dynamic::{DynamicBucket, DynamicEvaluatedLayer};
use mln_engine::layer::layer_resource::{DecodedResource, ResourceDecodeBuilder};
use mln_engine::layer::{Router, Routes};
use mln_engine::tile::{OverscaledTileID, UnwrappedTileID};
use mln_gfx::projection_variant::ProjectionVariant;
use mln_gfx::shaders::program::Program;
use mln_plugin_abi::pod::{AlignmentPod, ProjectionVariantPod, RENDER_PASS_OPAQUE, RENDER_PASS_TRANSLUCENT};
use mln_plugin_abi::wire::{WireAlignment, WireColor, WireMapMode, WireProjectionVariant, WireTileId};
use mln_plugin_abi::{AbiError, GuestOp, raw};
use mln_style::Style;
use mln_style::color::Color;
use mln_style::crs::Crs;
use mln_style::error::ErrorKind;
use mln_style::expression::functions::DynamicOverload;
use mln_style::hash::{HashMap, HashSet};
use mln_style::layer::SourceKind;
use mln_style::member::{ErasedMember, Place};
use mln_style::tile_id::CanonicalTileID;
use mln_style::time::Instant;
use mln_style::types::TranslateAnchorType;
use parking_lot::Mutex;

use crate::callback::UserData;
use crate::error::Error;
use crate::generated::types::{
    MLN_STATUS_ALREADY_EXISTS, MLN_STATUS_BUSY, MLN_STATUS_CANCELLED, MLN_STATUS_INVALID_ARGUMENT,
    MLN_STATUS_INVALID_STATE, MLN_STATUS_NOT_FOUND, MLN_STATUS_TARGET_LOST, MLN_STATUS_UNSUPPORTED,
    MLN_STATUS_WRONG_THREAD,
};
use crate::plugin_host::context::{
    HostBuildCx, HostEvaluateCx, HostFrame, HostLoadedResource, HostPrepareCx, HostTile, HostTileCx, HostUpdateCx,
};
use crate::plugin_host::extension::{HostCompiledExpr, HostExprCompileCx};
use crate::plugin_host::query::{HostFrameQueryCx, HostHitCx};
use crate::plugin_host::resources::{HostDraws, HostResources};
use crate::process_exit;

// ---------------------------------------------------------------------------
// Monotonic handle generator
// ---------------------------------------------------------------------------

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
static NEXT_NATIVE_OWNER: AtomicUsize = AtomicUsize::new(1);

pub(crate) fn next_handle() -> u64 {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn next_native_owner() -> usize {
    NEXT_NATIVE_OWNER.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Thread-local scratch buffer pool & zero-alloc RPC reply buffers
// ---------------------------------------------------------------------------

const MAX_RETAINED_SCRATCH: usize = 64 * 1024;

thread_local! {
    static SCRATCH_A: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
    static SCRATCH_B: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
}

/// Reusable thread-local byte buffer returned to TLS on drop.
///
/// Re-entrant safe: nested borrows take from the secondary slot or allocate a
/// fresh `Vec<u8>`, never panicking on aliasing.
pub(crate) struct ScratchBuf(Vec<u8>);

impl ScratchBuf {
    pub(crate) fn take() -> Self {
        let mut buf = SCRATCH_A.with(Cell::take);
        if buf.capacity() == 0 {
            let alt = SCRATCH_B.with(Cell::take);
            if alt.capacity() > 0 {
                buf = alt;
            }
        }
        buf.clear();
        Self(buf)
    }

    pub(crate) fn vec_mut(&mut self) -> &mut Vec<u8> {
        &mut self.0
    }
}

impl Deref for ScratchBuf {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for ScratchBuf {
    fn drop(&mut self) {
        let mut buf = core::mem::take(&mut self.0);
        if buf.capacity() == 0 || buf.capacity() > MAX_RETAINED_SCRATCH {
            return;
        }
        buf.clear();
        let displaced = SCRATCH_A.with(|slot| {
            let prev = slot.take();
            if buf.capacity() >= prev.capacity() {
                slot.set(buf);
                prev
            } else {
                slot.set(prev);
                buf
            }
        });
        if displaced.capacity() > 0 {
            SCRATCH_B.with(|slot| {
                let prev = slot.take();
                if displaced.capacity() >= prev.capacity() {
                    slot.set(displaced);
                } else {
                    slot.set(prev);
                }
            });
        }
    }
}

/// Reply byte buffer avoiding heap allocations on hot RPC paths.
#[derive(Default)]
pub(crate) enum ReplyBytes {
    #[default]
    Empty,
    Inline {
        buf: [u8; 96],
        len: u8,
    },
    Scratch(ScratchBuf),
    Owned(Vec<u8>),
}

impl ReplyBytes {
    pub(crate) fn from_slice_inline(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            Self::Empty
        } else if bytes.len() <= 96 {
            let mut buf = [0u8; 96];
            buf[..bytes.len()].copy_from_slice(bytes);
            Self::Inline { buf, len: bytes.len() as u8 }
        } else {
            let mut scratch = ScratchBuf::take();
            scratch.vec_mut().extend_from_slice(bytes);
            Self::Scratch(scratch)
        }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            Self::Empty => &[],
            Self::Inline { buf, len } => &buf[..usize::from(*len)],
            Self::Scratch(buf) => buf,
            Self::Owned(vec) => vec,
        }
    }
}

impl Deref for ReplyBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

/// Incoming transport and plugin instance identity for a guest-to-host RPC
/// call.
///
/// Unifies transport selection (so standalone WebAssembly guests can never
/// supply bytes decoded as host function pointers) with per-instance ownership
/// of persistent host handles (so one plugin instance cannot read, mutate,
/// clone, or release handles belonging to another plugin instance).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandleOwner {
    Native(usize),
    #[cfg(target_family = "wasm")]
    Wasm(u32),
}

pub(crate) type CommitAction = Box<dyn FnOnce() -> Result<(), Error>>;

#[derive(Default)]
pub(crate) struct HostReply {
    pub(crate) reply: ReplyBytes,
    pub(crate) payload: ReplyBytes,
    /// Deferred ownership acceptance and registration commit executed only
    /// after the native reply writer succeeds. Always `None` on hot paths.
    pub(crate) on_commit: Option<CommitAction>,
}

impl HostReply {
    pub(crate) const fn empty() -> Self {
        Self { reply: ReplyBytes::Empty, payload: ReplyBytes::Empty, on_commit: None }
    }

    pub(crate) fn inline(bytes: &[u8]) -> Self {
        Self { reply: ReplyBytes::from_slice_inline(bytes), payload: ReplyBytes::Empty, on_commit: None }
    }

    pub(crate) fn reply(bytes: Vec<u8>) -> Self {
        Self { reply: ReplyBytes::Owned(bytes), payload: ReplyBytes::Empty, on_commit: None }
    }

    pub(crate) fn payload(bytes: Vec<u8>) -> Self {
        Self { reply: ReplyBytes::Empty, payload: ReplyBytes::Owned(bytes), on_commit: None }
    }

    pub(crate) fn with_on_commit(mut self, commit: impl FnOnce() -> Result<(), Error> + 'static) -> Self {
        self.on_commit = Some(Box::new(commit));
        self
    }

    pub(crate) fn wire<T: mln_wire::Wire>(value: &T) -> Result<Self, Error> {
        let mut buf = ScratchBuf::take();
        mln_plugin_abi::encode_wire_into(value, buf.vec_mut()).map_err(abi_error)?;
        Ok(Self { reply: ReplyBytes::Scratch(buf), payload: ReplyBytes::Empty, on_commit: None })
    }

    pub(crate) fn wire_with_payload<T: mln_wire::Wire>(value: &T, payload: Vec<u8>) -> Result<Self, Error> {
        let mut buf = ScratchBuf::take();
        mln_plugin_abi::encode_wire_into(value, buf.vec_mut()).map_err(abi_error)?;
        Ok(Self { reply: ReplyBytes::Scratch(buf), payload: ReplyBytes::Owned(payload), on_commit: None })
    }

    pub(crate) fn wire_with_payload_scratch<T: mln_wire::Wire>(value: &T, payload: ScratchBuf) -> Result<Self, Error> {
        let mut buf = ScratchBuf::take();
        mln_plugin_abi::encode_wire_into(value, buf.vec_mut()).map_err(abi_error)?;
        Ok(Self { reply: ReplyBytes::Scratch(buf), payload: ReplyBytes::Scratch(payload), on_commit: None })
    }
}

#[derive(Default)]
pub(crate) struct GuestReply {
    pub(crate) reply: Vec<u8>,
    #[cfg_attr(
        not(target_family = "wasm"),
        expect(dead_code, reason = "read on wasm32; native hot paths decode directly via invoke_with")
    )]
    pub(crate) payload: Vec<u8>,
}

#[expect(clippy::needless_pass_by_value, reason = "used directly as Result::map_err callback")]
pub(crate) fn abi_error(err: AbiError) -> Error {
    Error::invalid_argument(err.to_string())
}

pub(crate) fn status_to_error(status: raw::Status, message: String) -> Error {
    let kind = match status {
        MLN_STATUS_INVALID_ARGUMENT => ErrorKind::InvalidArgument,
        MLN_STATUS_INVALID_STATE => ErrorKind::InvalidState,
        MLN_STATUS_UNSUPPORTED => ErrorKind::Unsupported,
        MLN_STATUS_CANCELLED => ErrorKind::Cancelled,
        MLN_STATUS_BUSY => ErrorKind::Busy,
        MLN_STATUS_TARGET_LOST => ErrorKind::TargetLost,
        MLN_STATUS_NOT_FOUND => ErrorKind::NotFound,
        MLN_STATUS_ALREADY_EXISTS => ErrorKind::AlreadyExists,
        MLN_STATUS_WRONG_THREAD => return Error::wrong_thread(message),
        _ => ErrorKind::Failed,
    };
    Error::new(kind, message)
}

// ---------------------------------------------------------------------------
// Guest invocation target (Native function pointer vs Wasm bridge instance)
// ---------------------------------------------------------------------------

type NativeInvokeFn = unsafe extern "C" fn(
    *mut c_void,
    u32,
    u64,
    raw::BufferView,
    raw::BufferView,
    *const raw::ReplyWriter,
    *mut raw::Diagnostic,
) -> raw::Status;

pub(crate) enum GuestTarget {
    Native {
        invoke: NativeInvokeFn,
        user_data: UserData,
        release_user_data: raw::UserDataReleaseFn,
        accepted: AtomicBool,
    },
    #[cfg(target_family = "wasm")]
    Wasm {
        instance_id: u32,
        registration_id: u64,
        guard: Arc<web::WasmInstanceGuard>,
        accepted: AtomicBool,
        send_release: bool,
    },
}

impl GuestTarget {
    pub(crate) fn accept(&self) {
        match self {
            Self::Native { accepted, .. } => accepted.store(true, Ordering::Release),
            #[cfg(target_family = "wasm")]
            Self::Wasm { accepted, .. } => accepted.store(true, Ordering::Release),
        }
    }

    /// Invokes the guest within an active [`CallScope`] entered specifically
    /// for this invocation, running `decode(reply, payload)` directly on the
    /// borrowed reply writer buffers (avoiding reply `Vec<u8>` copies on native).
    pub(crate) fn invoke_scoped_with<R, F>(
        &self,
        _scope: &CallScope,
        op: GuestOp,
        handle: u64,
        req: &[u8],
        payload: &[u8],
        decode: F,
    ) -> Result<R, Error>
    where
        F: FnOnce(&[u8], &[u8]) -> Result<R, Error>,
    {
        if process_exit::exiting() {
            return Err(Error::invalid_state("process is exiting"));
        }
        match self {
            Self::Native { invoke, user_data, .. } => {
                struct Slot<F, R> {
                    decode: Option<F>,
                    outcome: Option<Result<R, Error>>,
                }

                unsafe extern "C" fn capture<F, R>(
                    context: *mut c_void,
                    reply: raw::BufferView,
                    payload: raw::BufferView,
                ) -> raw::Status
                where
                    F: FnOnce(&[u8], &[u8]) -> Result<R, Error>,
                {
                    let outcome = mln_engine::exec::panic::catch(|| -> Result<(), Error> {
                        if context.is_null() {
                            return Err(Error::invalid_argument("reply writer context must not be null"));
                        }
                        // SAFETY: `context` points to the stack-allocated `Slot` in `invoke_scoped_with`.
                        let slot = unsafe { &mut *context.cast::<Slot<F, R>>() };
                        let reply_bytes = if reply.size > 0 {
                            if reply.data.is_null() {
                                return Err(Error::invalid_argument("reply data is null with nonzero size"));
                            }
                            // SAFETY: non-null with `reply.size` readable bytes.
                            unsafe { core::slice::from_raw_parts(reply.data.cast::<u8>(), reply.size) }
                        } else {
                            &[]
                        };
                        let payload_bytes = if payload.size > 0 {
                            if payload.data.is_null() {
                                return Err(Error::invalid_argument("payload data is null with nonzero size"));
                            }
                            // SAFETY: non-null with `payload.size` readable bytes.
                            unsafe { core::slice::from_raw_parts(payload.data.cast::<u8>(), payload.size) }
                        } else {
                            &[]
                        };
                        if let Some(decode) = slot.decode.take() {
                            slot.outcome = Some(decode(reply_bytes, payload_bytes));
                        }
                        Ok(())
                    });
                    match outcome {
                        Ok(Ok(())) => raw::STATUS_OK,
                        Ok(Err(err)) => err.status(),
                        Err(_) => raw::STATUS_NATIVE_ERROR,
                    }
                }

                let mut slot = Slot { decode: Some(decode), outcome: None };
                let writer =
                    raw::ReplyWriter { context: core::ptr::from_mut(&mut slot).cast(), write: Some(capture::<F, R>) };
                // Avoid zeroing the 4 KiB diagnostic buffer on every call: set
                // `size` and NUL-terminate `message[0]` so `CStr::from_ptr` is
                // valid even if a failing callee leaves `message` untouched.
                let mut diag = MaybeUninit::<raw::Diagnostic>::uninit();
                let diag_ptr = diag.as_mut_ptr();
                // SAFETY: `diag_ptr` points to writable `MaybeUninit<raw::Diagnostic>`.
                unsafe {
                    (&raw mut (*diag_ptr).size).write(size_of::<raw::Diagnostic>() as u32);
                    (&raw mut (*diag_ptr).message).cast::<core::ffi::c_char>().write(0);
                }
                // SAFETY: `req`, `payload`, `writer`, and `diag_ptr` stay alive across the synchronous call.
                let status = unsafe {
                    invoke(
                        user_data.get(),
                        op.as_u32(),
                        handle,
                        raw::BufferView::from_slice(req),
                        raw::BufferView::from_slice(payload),
                        &raw const writer,
                        diag_ptr,
                    )
                };
                if status == raw::STATUS_OK {
                    if let Some(outcome) = slot.outcome {
                        outcome
                    } else if let Some(decode) = slot.decode.take() {
                        decode(&[], &[])
                    } else {
                        Err(Error::failed("plugin callback produced no reply"))
                    }
                } else {
                    // SAFETY: `message[0]` was initialized to 0 and any callee diagnostic write is NUL-terminated.
                    let msg = unsafe { CStr::from_ptr((&raw const (*diag_ptr).message).cast()) }.to_string_lossy();
                    let msg = if msg.is_empty() {
                        format!("plugin callback {op:?} failed with status {status}")
                    } else {
                        msg.into_owned()
                    };
                    Err(status_to_error(status, msg))
                }
            }
            #[cfg(target_family = "wasm")]
            Self::Wasm { instance_id, guard, .. } => {
                let _guard = ActiveWasmGuard::push(Arc::clone(guard));
                let reply = web::invoke(*instance_id, op, handle, req, payload)?;
                decode(&reply.reply, &reply.payload)
            }
        }
    }

    pub(crate) fn invoke_scoped(
        &self,
        scope: &CallScope,
        op: GuestOp,
        handle: u64,
        req: &[u8],
        payload: &[u8],
    ) -> Result<GuestReply, Error> {
        self.invoke_scoped_with(scope, op, handle, req, payload, |reply, payload| {
            Ok(GuestReply { reply: reply.to_vec(), payload: payload.to_vec() })
        })
    }

    /// Invokes a zero-handle guest callback inside a fresh empty [`CallScope`]
    /// frame so nested calls cannot resolve borrowed handles or registration
    /// state from an enclosing callback on the same thread.
    pub(crate) fn invoke_isolated_with<R, F>(
        &self,
        op: GuestOp,
        handle: u64,
        req: &[u8],
        payload: &[u8],
        decode: F,
    ) -> Result<R, Error>
    where
        F: FnOnce(&[u8], &[u8]) -> Result<R, Error>,
    {
        let scope = CallScope::enter();
        self.invoke_scoped_with(&scope, op, handle, req, payload, decode)
    }

    pub(crate) fn invoke_isolated(
        &self,
        op: GuestOp,
        handle: u64,
        req: &[u8],
        payload: &[u8],
    ) -> Result<GuestReply, Error> {
        let scope = CallScope::enter();
        self.invoke_scoped(&scope, op, handle, req, payload)
    }
}

impl Drop for GuestTarget {
    fn drop(&mut self) {
        if process_exit::exiting() {
            return;
        }
        match self {
            Self::Native { user_data, release_user_data, accepted, .. } => {
                if *accepted.get_mut()
                    && let Some(release) = *release_user_data
                {
                    crate::export::catch_and_log(|| {
                        let _scope = CallScope::enter();
                        // SAFETY: caller's contract: called once after all owners drop.
                        unsafe { release(user_data.get()) };
                    });
                }
            }
            #[cfg(target_family = "wasm")]
            Self::Wasm { instance_id, registration_id, guard, accepted, send_release } => {
                if *accepted.get_mut() && *send_release {
                    crate::export::catch_and_log(|| {
                        let _scope = CallScope::enter();
                        let _guard = ActiveWasmGuard::push(Arc::clone(guard));
                        let _ = web::invoke(*instance_id, GuestOp::ReleaseRegistration, *registration_id, &[], &[]);
                    });
                }
            }
        }
    }
}

/// Decodes a registration callback target according to the incoming
/// [`HandleOwner`]: `HandleOwner::Wasm` requires an empty payload and binds the
/// active Wasm instance, while `HandleOwner::Native` parses
/// `mln_plugin_registration_callbacks`.
pub(crate) fn parse_registration_target(
    owner: HandleOwner,
    payload: &[u8],
    registration_id: u64,
    send_release_on_wasm: bool,
) -> Result<Arc<GuestTarget>, Error> {
    match owner {
        #[cfg(target_family = "wasm")]
        HandleOwner::Wasm(owner_instance_id) => {
            if !payload.is_empty() {
                return Err(Error::invalid_argument("WebAssembly plugin registration callbacks payload must be empty"));
            }
            let guard = active_wasm_instance().ok_or_else(|| {
                Error::invalid_state("WebAssembly plugin registration outside an active WebAssembly plugin call")
            })?;
            let instance_id = guard.instance_id();
            if instance_id != owner_instance_id {
                return Err(Error::invalid_state("WebAssembly plugin instance mismatch during registration"));
            }
            Ok(Arc::new(GuestTarget::Wasm {
                instance_id,
                registration_id,
                guard,
                accepted: AtomicBool::new(false),
                send_release: send_release_on_wasm,
            }))
        }
        HandleOwner::Native(_) => {
            let _ = (registration_id, send_release_on_wasm);
            if payload.is_empty() {
                return Err(Error::invalid_argument(
                    "native registration requires mln_plugin_registration_callbacks in payload",
                ));
            }
            let expected_size = size_of::<raw::RegistrationCallbacks>();
            if payload.len() < expected_size {
                return Err(Error::invalid_argument(format!(
                    "registration callbacks payload too small: got {}, expected at least {expected_size}",
                    payload.len()
                )));
            }
            let mut cb = MaybeUninit::<raw::RegistrationCallbacks>::uninit();
            // SAFETY: `payload.len() >= size_of::<RegistrationCallbacks>()`; unaligned byte copy.
            let cb = unsafe {
                core::ptr::copy_nonoverlapping(payload.as_ptr(), cb.as_mut_ptr().cast::<u8>(), expected_size);
                cb.assume_init()
            };
            if (cb.size as usize) < expected_size {
                return Err(Error::invalid_argument(format!(
                    "registration callbacks size {} is smaller than {expected_size}",
                    cb.size
                )));
            }
            if cb.flags != 0 {
                return Err(Error::invalid_argument(format!(
                    "registration callbacks flags must be 0, got {}",
                    cb.flags
                )));
            }
            let Some(invoke) = cb.invoke else {
                return Err(Error::invalid_argument("registration callbacks invoke must not be null"));
            };
            Ok(Arc::new(GuestTarget::Native {
                invoke,
                user_data: UserData::new(cb.user_data),
                release_user_data: cb.release_user_data,
                accepted: AtomicBool::new(false),
            }))
        }
    }
}

// ---------------------------------------------------------------------------
// Per-load transactional staging (committed only after mln_plugin_entry returns OK)
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct StagedLoad {
    layers: Vec<layer::StagedLayer>,
    expressions: Vec<(String, Vec<DynamicOverload>)>,
    projections: Vec<Crs>,
    members: Vec<Arc<dyn ErasedMember>>,
    routers: Vec<Arc<dyn Router>>,
    targets: Vec<Arc<GuestTarget>>,
    layer_names: HashSet<String>,
    function_names: HashSet<String>,
    projection_names: HashSet<String>,
}

impl StagedLoad {
    pub(crate) fn has_layer_type(&self, name: &str) -> bool {
        self.layer_names.contains(name)
    }

    pub(crate) fn has_function(&self, name: &str) -> bool {
        self.function_names.contains(name)
    }

    pub(crate) fn has_projection(&self, name: &str) -> bool {
        self.projection_names.contains(name)
    }

    pub(crate) fn has_member(&self, place: Place, name: &str) -> bool {
        self.members.iter().any(|m| m.place() == place && m.name() == name)
    }

    pub(crate) fn stage_layer(&mut self, staged_layer: layer::StagedLayer, target: Arc<GuestTarget>) {
        self.layer_names.insert(staged_layer.name().to_owned());
        self.layers.push(staged_layer);
        self.targets.push(target);
    }

    pub(crate) fn stage_expression(&mut self, name: String, overloads: Vec<DynamicOverload>, target: Arc<GuestTarget>) {
        self.function_names.insert(name.clone());
        self.expressions.push((name, overloads));
        self.targets.push(target);
    }

    pub(crate) fn stage_projection(&mut self, crs: Crs, target: Arc<GuestTarget>) {
        self.projection_names.insert(crs.name.clone());
        self.projections.push(crs);
        self.targets.push(target);
    }

    pub(crate) fn stage_member(&mut self, member: Arc<dyn ErasedMember>, target: Arc<GuestTarget>) {
        self.members.push(member);
        self.targets.push(target);
    }

    pub(crate) fn stage_router(&mut self, router: Arc<dyn Router>, target: Arc<GuestTarget>) {
        self.routers.push(router);
        self.targets.push(target);
    }

    /// Commits all validated staged registrations into `builder` and appends
    /// their [`GuestTarget`]s to `keep_alive`.
    pub(crate) fn commit(
        self,
        builder: &mut mln_engine::RegistryBuilder,
        keep_alive: &mut Vec<Arc<dyn Any + Send + Sync>>,
    ) -> Result<(), Error> {
        let mut leaked_layers = Vec::with_capacity(self.layers.len());
        for staged_layer in self.layers {
            leaked_layers.push(staged_layer.leak()?);
        }
        for layer_type in leaked_layers {
            builder.add_dynamic_layer_type(layer_type).map_err(|e| Error::invalid_argument(e.to_string()))?;
        }
        for (name, overloads) in self.expressions {
            builder.functions_mut().add_dynamic(&name, overloads).map_err(crate::registry::map_register_error)?;
        }
        for crs in self.projections {
            builder.add_projection(crs).map_err(crate::registry::map_register_error)?;
        }
        for member in self.members {
            builder.add_erased_member(member).map_err(|err| Error::new(ErrorKind::AlreadyExists, err.to_string()))?;
        }
        for router in self.routers {
            builder.add_arc_router(router);
        }
        for target in self.targets {
            keep_alive.push(target);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Scoped thread-local call context (registration + borrowed handles)
// ---------------------------------------------------------------------------

pub(crate) struct RegistrationScope {
    pub(crate) builder: *const mln_engine::RegistryBuilder,
    pub(crate) staged: *mut StagedLoad,
}

#[derive(Clone, Copy)]
pub(crate) enum BorrowedEntry {
    EvaluatedLayer(*const DynamicEvaluatedLayer),
    EvaluateCx(*const HostEvaluateCx<'static>),
    UpdateCx(*mut HostUpdateCx<'static, 'static, 'static>),
    TileCx(*mut HostTileCx<'static, 'static, 'static>),
    PrepareCx(*mut HostPrepareCx<'static, 'static, 'static>),
    Frame(*const HostFrame<'static, 'static>),
    View(*const View),
    Tile(*const HostTile<'static>),
    TileGeometry(*const DynamicBucket),
    Resources(*const HostResources),
    Draws(*mut HostDraws<'static>),
    TileBuildCx(*mut HostBuildCx<'static>),
    TileGeometryBuilder(*mut DynamicBucket),
    ResourceBuilder(*mut ResourceDecodeBuilder),
    HitCx(*const HostHitCx<'static>),
    FrameQueryCx(*mut HostFrameQueryCx<'static>),
    ExprCompileCx(*mut HostExprCompileCx<'static>),
    StyleView(*const Style),
    Routes(*mut Routes),
    AfterGpu(*const AfterGpu),
}

struct CallStack {
    entries: Vec<(u64, BorrowedEntry)>,
    frame_bases: Vec<usize>,
    registrations: Vec<(usize, RegistrationScope)>,
}

impl CallStack {
    const fn new() -> Self {
        Self { entries: Vec::new(), frame_bases: Vec::new(), registrations: Vec::new() }
    }
}

thread_local! {
    static CALL_STACK: Mutex<CallStack> = const { Mutex::new(CallStack::new()) };
    #[cfg(target_family = "wasm")]
    static ACTIVE_WASM: Mutex<Vec<Arc<web::WasmInstanceGuard>>> = const { Mutex::new(Vec::new()) };
}

#[cfg(target_family = "wasm")]
pub(crate) struct ActiveWasmGuard {
    _not_send: PhantomData<*const ()>,
}

#[cfg(target_family = "wasm")]
impl ActiveWasmGuard {
    pub(crate) fn push(guard: Arc<web::WasmInstanceGuard>) -> Self {
        ACTIVE_WASM.with(|stack| stack.lock().push(guard));
        Self { _not_send: PhantomData }
    }
}

#[cfg(target_family = "wasm")]
impl Drop for ActiveWasmGuard {
    fn drop(&mut self) {
        ACTIVE_WASM.with(|stack| {
            let _ = stack.lock().pop();
        });
    }
}

#[cfg(target_family = "wasm")]
pub(crate) fn active_wasm_instance() -> Option<Arc<web::WasmInstanceGuard>> {
    ACTIVE_WASM.with(|stack| stack.lock().last().cloned())
}

/// RAII scope pushing a call frame onto the current thread's flat stack and
/// truncating it unconditionally on drop so borrowed handles can never outlive
/// their synchronous callback.
pub(crate) struct CallScope {
    has_registration: bool,
    _not_send: PhantomData<*const ()>,
}

impl CallScope {
    pub(crate) fn enter() -> Self {
        CALL_STACK.with(|stack| {
            let mut stack = stack.lock();
            let base = stack.entries.len();
            stack.frame_bases.push(base);
        });
        Self { has_registration: false, _not_send: PhantomData }
    }

    pub(crate) fn enter_registration(builder: &mln_engine::RegistryBuilder, staged: &mut StagedLoad) -> Self {
        CALL_STACK.with(|stack| {
            let mut stack = stack.lock();
            let base = stack.entries.len();
            let depth = stack.frame_bases.len();
            stack.frame_bases.push(base);
            stack.registrations.push((
                depth,
                RegistrationScope { builder: core::ptr::from_ref(builder), staged: core::ptr::from_mut(staged) },
            ));
        });
        Self { has_registration: true, _not_send: PhantomData }
    }

    #[expect(clippy::unused_self, reason = "witnesses an active CallScope on the stack")]
    pub(crate) fn register(&self, entry: BorrowedEntry) -> u64 {
        let id = next_handle();
        CALL_STACK.with(|stack| {
            stack.lock().entries.push((id, entry));
        });
        id
    }
}

impl Drop for CallScope {
    fn drop(&mut self) {
        CALL_STACK.with(|stack| {
            let mut stack = stack.lock();
            if let Some(base) = stack.frame_bases.pop() {
                stack.entries.truncate(base);
            }
            if self.has_registration {
                let _ = stack.registrations.pop();
            }
        });
    }
}

/// Inserts an additional borrowed handle into the currently active call frame
/// (for example when `HOST_OP_FRAME_INFO` returns a `view_handle`, or
/// `HOST_OP_PREPARE_CX_INFO` returns `tile_handles` / `resources_handle`).
pub(crate) fn push_borrowed(entry: BorrowedEntry) -> Result<u64, Error> {
    let id = next_handle();
    let pushed = CALL_STACK.with(|stack| {
        let mut stack = stack.lock();
        if stack.frame_bases.is_empty() {
            return false;
        }
        stack.entries.push((id, entry));
        true
    });
    if pushed { Ok(id) } else { Err(Error::invalid_state("no active plugin call scope")) }
}

pub(crate) fn lookup_borrowed(handle: u64) -> Option<BorrowedEntry> {
    if handle == 0 {
        return None;
    }
    CALL_STACK.with(|stack| {
        let stack = stack.lock();
        let &base = stack.frame_bases.last()?;
        stack.entries[base..].iter().rev().find(|&&(id, _)| id == handle).map(|&(_, entry)| entry)
    })
}

pub(crate) fn with_registration<R>(
    f: impl FnOnce(&mln_engine::RegistryBuilder, &mut StagedLoad) -> Result<R, Error>,
) -> Result<R, Error> {
    let scope = CALL_STACK.with(|stack| {
        let stack = stack.lock();
        let current_len = stack.frame_bases.len();
        let (depth, r) = stack.registrations.last()?;
        (*depth + 1 == current_len).then_some((r.builder, r.staged))
    });
    let Some((builder_ptr, staged_ptr)) = scope else {
        return Err(Error::invalid_state("registration opcodes are only valid inside mln_plugin_entry"));
    };
    // SAFETY: `CallScope::enter_registration` keeps both references alive on the
    // stack across the synchronous `mln_plugin_entry` call on this thread.
    let (builder, staged) = unsafe { (&*builder_ptr, &mut *staged_ptr) };
    f(builder, staged)
}

// ---------------------------------------------------------------------------
// Global (Send + Sync) and render-thread (!Send) owned handle tables
// ---------------------------------------------------------------------------

/// Handle map associating each persistent host handle with the [`HandleOwner`]
/// that created or received it, enforcing ownership on lookup, mutation, and
/// release.
pub(crate) struct OwnedHandleMap<T> {
    entries: HashMap<u64, (HandleOwner, T)>,
}

impl<T> OwnedHandleMap<T> {
    fn new() -> Self {
        Self { entries: HashMap::default() }
    }

    pub(crate) fn insert(&mut self, owner: HandleOwner, id: u64, value: T) {
        self.entries.insert(id, (owner, value));
    }

    pub(crate) fn get(&self, owner: HandleOwner, id: u64) -> Option<&T> {
        let (entry_owner, value) = self.entries.get(&id)?;
        (*entry_owner == owner).then_some(value)
    }

    pub(crate) fn get_mut(&mut self, owner: HandleOwner, id: u64) -> Option<&mut T> {
        let (entry_owner, value) = self.entries.get_mut(&id)?;
        (*entry_owner == owner).then_some(value)
    }

    pub(crate) fn remove(&mut self, owner: HandleOwner, id: u64) -> Option<T> {
        if self.entries.get(&id).is_some_and(|(entry_owner, _)| *entry_owner == owner) {
            self.entries.remove(&id).map(|(_, value)| value)
        } else {
            None
        }
    }

    #[cfg(any(target_family = "wasm", test))]
    pub(crate) fn drain_owner(&mut self, owner: HandleOwner) -> Vec<T> {
        let keys: Vec<u64> = self.entries.iter().filter_map(|(&k, (o, _))| (*o == owner).then_some(k)).collect();
        let mut drained = Vec::with_capacity(keys.len());
        for k in keys {
            if let Some((_, value)) = self.entries.remove(&k) {
                drained.push(value);
            }
        }
        drained
    }

    #[cfg(test)]
    pub(crate) fn contains_key(&self, id: u64) -> bool {
        self.entries.contains_key(&id)
    }
}

/// Removes and drops all persistent host handles owned by `owner` across both
/// global and render-thread handle tables, always dropping values outside the
/// table locks to avoid reentrancy deadlocks.
#[cfg(any(target_family = "wasm", test))]
pub(crate) fn drain_owner_handles(owner: HandleOwner) {
    let (loaded, weak, exprs, after_gpus) = {
        let mut tables = GLOBAL_HANDLES.lock();
        let _ = tables.programs.drain_owner(owner);
        (
            tables.loaded_resources.drain_owner(owner),
            tables.weak_resources.drain_owner(owner),
            tables.compiled_exprs.drain_owner(owner),
            tables.after_gpus.drain_owner(owner),
        )
    };
    drop((loaded, weak, exprs, after_gpus));

    let render_drained = with_render_handles(|tables| {
        (
            tables.vertex_buffers.drain_owner(owner),
            tables.index_buffers.drain_owner(owner),
            tables.textures.drain_owner(owner),
            tables.targets.drain_owner(owner),
            tables.paint_attributes.drain_owner(owner),
            tables.meshes.drain_owner(owner),
            tables.ground_heights.drain_owner(owner),
        )
    });
    drop(render_drained);
}

pub(crate) struct GlobalHandleTables {
    pub(crate) programs: OwnedHandleMap<&'static Program>,
    pub(crate) loaded_resources: OwnedHandleMap<Arc<HostLoadedResource>>,
    pub(crate) weak_resources: OwnedHandleMap<Weak<DecodedResource>>,
    pub(crate) compiled_exprs: OwnedHandleMap<Arc<HostCompiledExpr>>,
    pub(crate) after_gpus: OwnedHandleMap<SendAfterGpu>,
}

impl GlobalHandleTables {
    fn new() -> Self {
        Self {
            programs: OwnedHandleMap::new(),
            loaded_resources: OwnedHandleMap::new(),
            weak_resources: OwnedHandleMap::new(),
            compiled_exprs: OwnedHandleMap::new(),
            after_gpus: OwnedHandleMap::new(),
        }
    }
}

pub(crate) static GLOBAL_HANDLES: LazyLock<Mutex<GlobalHandleTables>> =
    LazyLock::new(|| Mutex::new(GlobalHandleTables::new()));

pub(crate) struct RenderHandleTables {
    pub(crate) vertex_buffers: OwnedHandleMap<VertexBuffer>,
    pub(crate) index_buffers: OwnedHandleMap<IndexBuffer>,
    pub(crate) textures: OwnedHandleMap<Texture>,
    pub(crate) targets: OwnedHandleMap<Target>,
    pub(crate) paint_attributes: OwnedHandleMap<PaintAttributes>,
    pub(crate) meshes: OwnedHandleMap<Mesh>,
    pub(crate) ground_heights: OwnedHandleMap<GroundHeights>,
}

impl RenderHandleTables {
    fn new() -> Self {
        Self {
            vertex_buffers: OwnedHandleMap::new(),
            index_buffers: OwnedHandleMap::new(),
            textures: OwnedHandleMap::new(),
            targets: OwnedHandleMap::new(),
            paint_attributes: OwnedHandleMap::new(),
            meshes: OwnedHandleMap::new(),
            ground_heights: OwnedHandleMap::new(),
        }
    }
}

thread_local! {
    static RENDER_HANDLES: Mutex<RenderHandleTables> = Mutex::new(RenderHandleTables::new());
}

pub(crate) fn with_render_handles<R>(f: impl FnOnce(&mut RenderHandleTables) -> R) -> R {
    RENDER_HANDLES.with(|cell| f(&mut cell.lock()))
}

// ---------------------------------------------------------------------------
// Shared conversion helpers
// ---------------------------------------------------------------------------

pub(crate) fn instant_to_ns(instant: Instant) -> i64 {
    mln_style::time::instant_to_ns(instant)
}

fn canonical_tile_id(z: u32, x: u32, y: u32) -> Result<CanonicalTileID, Error> {
    if z > 32 {
        return Err(Error::invalid_argument(format!("tile_id.canonical_z {z} exceeds maximum 32")));
    }
    let extent = 1u64 << z;
    if u64::from(x) >= extent || u64::from(y) >= extent {
        return Err(Error::invalid_argument(format!(
            "tile_id coordinates ({x}, {y}) out of range for canonical_z {z}"
        )));
    }
    Ok(CanonicalTileID::new(z as u8, x, y))
}

pub(crate) fn overscaled_tile_id(id: WireTileId) -> Result<OverscaledTileID, Error> {
    let canonical = canonical_tile_id(id.canonical_z, id.canonical_x, id.canonical_y)?;
    let overscaled_z =
        u8::try_from(id.overscaled_z).map_err(|_| Error::invalid_argument("tile_id.overscaled_z out of range"))?;
    if overscaled_z < canonical.z {
        return Err(Error::invalid_argument(format!(
            "tile_id.overscaled_z {overscaled_z} must be >= canonical_z {}",
            canonical.z
        )));
    }
    let wrap = i16::try_from(id.wrap).map_err(|_| Error::invalid_argument("tile_id.wrap out of range"))?;
    Ok(OverscaledTileID::new(overscaled_z, wrap, canonical))
}

pub(crate) fn unwrapped_tile_id(id: WireTileId) -> Result<UnwrappedTileID, Error> {
    let canonical = canonical_tile_id(id.canonical_z, id.canonical_x, id.canonical_y)?;
    let wrap = i16::try_from(id.wrap).map_err(|_| Error::invalid_argument("tile_id.wrap out of range"))?;
    Ok(UnwrappedTileID::with_wrap(wrap, canonical))
}

pub(crate) fn from_overscaled_tile_id(id: OverscaledTileID) -> WireTileId {
    WireTileId {
        overscaled_z: u32::from(id.overscaled_z),
        wrap: i32::from(id.wrap),
        canonical_z: u32::from(id.canonical.z),
        canonical_x: id.canonical.x,
        canonical_y: id.canonical.y,
    }
}

pub(crate) fn from_unwrapped_tile_id(id: UnwrappedTileID) -> WireTileId {
    WireTileId {
        overscaled_z: u32::from(id.canonical.z),
        wrap: i32::from(id.wrap),
        canonical_z: u32::from(id.canonical.z),
        canonical_x: id.canonical.x,
        canonical_y: id.canonical.y,
    }
}

pub(crate) fn from_color(color: Color) -> WireColor {
    let [r, g, b, a] = color.straight_rgba();
    WireColor { r, g, b, a }
}

pub(crate) fn validate_color(r: f32, g: f32, b: f32, a: f32, label: &str) -> Result<Color, Error> {
    if !r.is_finite() || !g.is_finite() || !b.is_finite() || !a.is_finite() {
        return Err(Error::invalid_argument(format!("{label} components must be finite")));
    }
    if !(0.0..=1.0).contains(&a) {
        return Err(Error::invalid_argument(format!("{label} alpha {a} must be in 0.0..=1.0")));
    }
    Ok(Color::rgba(r, g, b, a))
}

pub(crate) fn to_color(color: WireColor) -> Result<Color, Error> {
    validate_color(color.r, color.g, color.b, color.a, "color")
}

pub(crate) fn from_projection_variant_pod(variant: ProjectionVariant) -> ProjectionVariantPod {
    match variant {
        ProjectionVariant::Mercator => ProjectionVariantPod::Mercator,
        ProjectionVariant::Globe => ProjectionVariantPod::Globe,
        ProjectionVariant::Terrain => ProjectionVariantPod::MercatorStanding,
        ProjectionVariant::GlobeTerrain => ProjectionVariantPod::GlobeStanding,
    }
}

pub(crate) fn to_projection_variant_wire(variant: WireProjectionVariant) -> ProjectionVariant {
    match variant {
        WireProjectionVariant::Mercator => ProjectionVariant::Mercator,
        WireProjectionVariant::Globe => ProjectionVariant::Globe,
        WireProjectionVariant::MercatorStanding => ProjectionVariant::Terrain,
        WireProjectionVariant::GlobeStanding => ProjectionVariant::GlobeTerrain,
    }
}

pub(crate) fn to_translate_anchor_wire(alignment: WireAlignment) -> TranslateAnchorType {
    match alignment {
        WireAlignment::Map => TranslateAnchorType::Map,
        WireAlignment::Viewport => TranslateAnchorType::Viewport,
    }
}

pub(crate) fn to_translate_anchor_pod(alignment: AlignmentPod) -> TranslateAnchorType {
    match alignment {
        AlignmentPod::Map => TranslateAnchorType::Map,
        AlignmentPod::Viewport => TranslateAnchorType::Viewport,
    }
}

pub(crate) fn from_map_mode(mode: MapMode) -> WireMapMode {
    match mode {
        MapMode::Continuous => WireMapMode::Continuous,
        MapMode::Static => WireMapMode::Static,
        MapMode::Tile => WireMapMode::Tile,
    }
}

pub(crate) fn render_pass_to_flags(pass: RenderPass) -> u32 {
    let mut flags = 0u32;
    if pass & RenderPass::OPAQUE != RenderPass::NONE {
        flags |= RENDER_PASS_OPAQUE;
    }
    if pass & RenderPass::TRANSLUCENT != RenderPass::NONE {
        flags |= RENDER_PASS_TRANSLUCENT;
    }
    flags
}

pub(crate) fn to_layer_input(input: mln_plugin_abi::json::LayerInputJson) -> (SourceKind, bool) {
    use mln_plugin_abi::json::LayerInputJson;
    match input {
        LayerInputJson::Frame => (SourceKind::None, false),
        LayerInputJson::ViewportTiles => (SourceKind::None, true),
        LayerInputJson::GeometryTiles => (SourceKind::Geometry, false),
        LayerInputJson::RasterTiles => (SourceKind::Raster, false),
        LayerInputJson::RasterDemTiles => (SourceKind::RasterDem, false),
        LayerInputJson::SourceTiles => (SourceKind::Any, false),
    }
}

#[cfg(test)]
mod tests;
