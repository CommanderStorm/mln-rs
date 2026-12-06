// DXC, from the `dxcompiler.dll` of the DLL search path, loaded when the
// first compiler is made, as wgpu loads it. Where `dxil.dll` sits beside it,
// DXC validates and signs what it compiles.
//
// What it compiles is kept in the disk cache (`mln_gfx::disk_cache`), under
// the versions of the compiler and the validator, the arguments and the
// source, so that the next process loads it instead.

use std::ffi::c_void;

use mln_gfx::disk_cache::{self, DiskCache};
use mln_glsl::Stage;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Graphics::Direct3D::Dxc::{
    CLSID_DxcCompiler, CLSID_DxcValidator, DXC_ARG_OPTIMIZATION_LEVEL3, DXC_CP_UTF8, DxcBuffer, IDxcBlob,
    IDxcCompiler3, IDxcResult, IDxcValidator, IDxcVersionInfo, IDxcVersionInfo2,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{GUID, HRESULT, Interface, PCWSTR, s, w};

use super::hlsl::Hlsl;
use crate::log_target;

/// `DxcCreateInstance`.
type CreateInstance = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

/// A loaded library, freed when dropped.
struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: nothing of the library's is in use: `Dxc` releases its
        // compiler first.
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

/// A DXC compiler.
pub(crate) struct Dxc {
    compiler: IDxcCompiler3,
    /// The versions of the compiler and the validator, which the DXIL
    /// depends on: the start of the disk cache's keys.
    versions: Vec<u8>,
    // After `compiler`, which is released first.
    _library: Library,
}

impl Dxc {
    /// Loads `dxcompiler.dll` and makes a compiler.
    pub(crate) fn load() -> Result<Dxc, String> {
        // SAFETY: the name is a valid string, and DXC's initialization is
        // safe to run.
        let library = Library(unsafe { LoadLibraryW(w!("dxcompiler.dll")) }.map_err(|error| format!("{error}"))?);
        // SAFETY: the library is loaded, and the name is a valid string.
        let create = unsafe { GetProcAddress(library.0, s!("DxcCreateInstance")) }
            .ok_or_else(|| "dxcompiler.dll has no DxcCreateInstance".to_owned())?;
        // SAFETY: `DxcCreateInstance` has this signature.
        let create: CreateInstance = unsafe { std::mem::transmute(create) };
        let mut compiler: Option<IDxcCompiler3> = None;
        // SAFETY: the pointer is to an interface of the IID asked for, which
        // `Option<IDxcCompiler3>` holds.
        unsafe { create(&CLSID_DxcCompiler, &IDxcCompiler3::IID, (&raw mut compiler).cast()) }
            .ok()
            .map_err(|error| format!("DxcCreateInstance: {error}"))?;
        let compiler = compiler.ok_or_else(|| "DxcCreateInstance made no compiler".to_owned())?;
        let mut validator: Option<IDxcValidator> = None;
        // SAFETY: as above, for the validator, which fails without
        // `dxil.dll`.
        let _ = unsafe { create(&CLSID_DxcValidator, &IDxcValidator::IID, (&raw mut validator).cast()) };
        let mut versions = b"dxc".to_vec();
        append_version(&mut versions, Some(&compiler));
        append_version(&mut versions, validator.as_ref());
        Ok(Dxc { compiler, versions, _library: library })
    }

    /// Compiles a stage's HLSL to DXIL, for shader model 6.0, or loads what
    /// a compile of the same left in `cache`.
    pub(crate) fn compile(&self, stage: Stage, hlsl: &Hlsl, cache: Option<&DiskCache>) -> Result<Vec<u8>, String> {
        let entry_point: Vec<u16> = hlsl.entry_point.encode_utf16().chain([0]).collect();
        let profile = match stage {
            Stage::Vertex => w!("vs_6_0"),
            Stage::Fragment => w!("ps_6_0"),
        };
        let arguments = [
            w!("-E"),
            PCWSTR(entry_point.as_ptr()),
            w!("-T"),
            profile,
            // naga writes HLSL 2018.
            w!("-HV"),
            w!("2018"),
            DXC_ARG_OPTIMIZATION_LEVEL3,
            w!("-no-warnings"),
        ];
        let Some(cache) = cache else { return self.compile_uncached(hlsl, &arguments) };
        let mut key = self.versions.clone();
        for argument in arguments {
            // SAFETY: each argument is a string that ends with a null.
            for unit in unsafe { argument.as_wide() } {
                key.extend_from_slice(&unit.to_le_bytes());
            }
            key.extend_from_slice(&[0, 0]);
        }
        key.extend_from_slice(hlsl.source.as_bytes());
        let name = disk_cache::entry_name("dxil", &key);
        if let Some(dxil) = cache.load(&name, &key) {
            return Ok(dxil);
        }
        let dxil = self.compile_uncached(hlsl, &arguments)?;
        cache.store(&name, &key, &dxil);
        Ok(dxil)
    }

    fn compile_uncached(&self, hlsl: &Hlsl, arguments: &[PCWSTR]) -> Result<Vec<u8>, String> {
        let source = DxcBuffer { Ptr: hlsl.source.as_ptr().cast(), Size: hlsl.source.len(), Encoding: DXC_CP_UTF8.0 };
        // SAFETY: the buffer and the arguments outlive the call.
        let result: IDxcResult = unsafe { self.compiler.Compile(&raw const source, Some(arguments), None) }
            .map_err(|error| format!("DXC: {error}"))?;
        // SAFETY: the result is DXC's, and the blobs it hands out live as
        // long as they are held.
        unsafe {
            let status = result.GetStatus().map_err(|error| format!("DXC: {error}"))?;
            if status.is_err() {
                let errors = result.GetErrorBuffer().map_err(|error| format!("DXC: {error}"))?;
                return Err(format!("DXC: {}", String::from_utf8_lossy(bytes(&errors))));
            }
            let object = result.GetResult().map_err(|error| format!("DXC: {error}"))?;
            Ok(bytes(&object).to_vec())
        }
    }
}

/// Appends the version of a DXC object, its commit where it reports one, or
/// a zero for none.
fn append_version(key: &mut Vec<u8>, object: Option<&impl Interface>) {
    let Some(info) = object.and_then(|object| object.cast::<IDxcVersionInfo>().ok()) else {
        key.push(0);
        return;
    };
    key.push(1);
    let (mut major, mut minor) = (0, 0);
    // SAFETY: the pointers are to live integers.
    if unsafe { info.GetVersion(&raw mut major, &raw mut minor) }.is_err() {
        tracing::debug!(target: log_target::RENDER, "DXC reports no version");
    }
    key.extend_from_slice(&major.to_le_bytes());
    key.extend_from_slice(&minor.to_le_bytes());
    let Ok(info) = info.cast::<IDxcVersionInfo2>() else { return };
    let (mut count, mut hash) = (0, std::ptr::null_mut());
    // SAFETY: the pointers are to a live integer and a live pointer, which
    // DXC sets to a string of its allocator's, freed here.
    unsafe {
        if info.GetCommitInfo(&raw mut count, &raw mut hash).is_ok() && !hash.is_null() {
            key.extend_from_slice(&count.to_le_bytes());
            key.extend_from_slice(std::ffi::CStr::from_ptr(hash).to_bytes());
            key.push(0);
        }
        if !hash.is_null() {
            CoTaskMemFree(Some(hash.cast_const().cast()));
        }
    }
}

/// The bytes of a blob.
///
/// # Safety
///
/// The blob's buffer is valid while it is held.
unsafe fn bytes(blob: &IDxcBlob) -> &[u8] {
    // SAFETY: the buffer is the blob's, `size` bytes long.
    unsafe {
        let (data, size) = (blob.GetBufferPointer(), blob.GetBufferSize());
        if size == 0 { &[] } else { std::slice::from_raw_parts(data.cast(), size) }
    }
}
