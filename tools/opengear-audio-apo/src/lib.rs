//! OpenGear Voice DSP — Standalone Windows Core Audio Software APO (`opengear_audio_apo.dll`).
//!
//! 100% open-source, clean-room Rust COM DLL loaded directly by Windows `audiodg.exe`.
//! Implements `IAudioProcessingObject`, `IAudioProcessingObjectRT`,
//! `IAudioProcessingObjectConfiguration`, `IAudioSystemEffects`, and `IAudioSystemEffects2`.
//!
//! Reads live [`VoiceDspParams`] lock-free from `Global\OpenGearVoiceApoState` shared memory
//! (falling back to `%ProgramData%\OpenGear\voice_apo.bin`) and processes 32-bit IEEE float
//! microphone audio in-place with zero heap allocations on the real-time audio thread.

#![cfg(windows)]
#![allow(non_snake_case, non_camel_case_types)]

#[allow(dead_code)] // Shared with opengear-platform; the APO only reads params.
#[path = "../../../crates/opengear-platform/src/voice_dsp.rs"]
mod voice_dsp;

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering, fence};
use voice_dsp::{
    HEARTBEAT_WORD, MAX_CHANNELS, PARAMS_WORDS, SEQ_WORD, VoiceDspChain, VoiceDspParams,
};

/// `Global\OpenGearVoiceApoState`, NUL-terminated UTF-16: opening it is retried from the
/// real-time thread, which must not allocate.
const SHM_NAME: [u16; 29] = utf16z(r"Global\OpenGearVoiceApoState");

const fn utf16z<const N: usize>(s: &str) -> [u16; N] {
    let b = s.as_bytes();
    assert!(b.len() + 1 == N);
    let mut out = [0u16; N];
    let mut i = 0;
    while i < b.len() {
        out[i] = b[i] as u16;
        i += 1;
    }
    out
}

#[allow(clippy::upper_case_acronyms)] // Standard Windows COM ABI name.
type HRESULT = i32;
const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
const E_POINTER: HRESULT = 0x8000_4003u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000Eu32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const APOERR_FORMAT_NOT_SUPPORTED: HRESULT = 0x887D_000Au32 as i32;
const BUFFER_VALID: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms)] // Standard Windows COM ABI name.
pub struct GUID {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const CLSID_OPENGEAR_APO: GUID = GUID {
    data1: 0xA7E3_C910,
    data2: 0x5B2F,
    data3: 0x4E8A,
    data4: [0x9C, 0x1D, 0x7F, 0x3E, 0x2A, 0x1B, 0x4C, 0x5D],
};

const IID_IUNKNOWN: GUID = GUID {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_ICLASSFACTORY: GUID = GUID {
    data1: 0x0000_0001,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_IAPO: GUID = GUID {
    data1: 0xFD7F_2B29,
    data2: 0x24D0,
    data3: 0x4B5C,
    data4: [0xB1, 0x77, 0x59, 0x2C, 0x39, 0xF9, 0xCA, 0x10],
};
const IID_IAPO_RT: GUID = GUID {
    data1: 0x9E1D_6A6D,
    data2: 0xDDBC,
    data3: 0x4E95,
    data4: [0xA4, 0xC7, 0xAD, 0x64, 0xBA, 0x37, 0x84, 0x6C],
};
const IID_IAPO_CFG: GUID = GUID {
    data1: 0x0E5E_D805,
    data2: 0xABA6,
    data3: 0x49C3,
    data4: [0x8F, 0x9A, 0x2B, 0x8C, 0x88, 0x9C, 0x4F, 0xA8],
};
const IID_IAUDIO_SYSTEM_EFFECTS: GUID = GUID {
    data1: 0x5FA0_0F27,
    data2: 0xADD6,
    data3: 0x499A,
    data4: [0x8A, 0x9D, 0x6B, 0x98, 0x52, 0x1F, 0xA7, 0x5B],
};
const IID_IAUDIO_SYSTEM_EFFECTS2: GUID = GUID {
    data1: 0xBAFE_99D2,
    data2: 0x7436,
    data3: 0x44CE,
    data4: [0x9E, 0x0E, 0x4D, 0x89, 0xAF, 0xBF, 0xFF, 0x56],
};
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID = GUID {
    data1: 0x0000_0003,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemAlloc(cb: usize) -> *mut c_void;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OpenFileMappingW(
        dwDesiredAccess: u32,
        bInheritHandle: i32,
        lpName: *const u16,
    ) -> *mut c_void;
    fn MapViewOfFile(
        hFileMappingObject: *mut c_void,
        dwDesiredAccess: u32,
        dwFileOffsetHigh: u32,
        dwFileOffsetLow: u32,
        dwNumberOfBytesToMap: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(lpBaseAddress: *const c_void) -> i32;
    fn CloseHandle(hObject: *mut c_void) -> i32;
}

const FILE_MAP_WRITE: u32 = 0x0002;
const FILE_MAP_READ: u32 = 0x0004;

static DLL_LOCK_COUNT: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
struct APO_REG_PROPERTIES {
    clsid: GUID,
    Flags: u32,
    szFriendlyName: [u16; 256],
    szCopyrightInfo: [u16; 256],
    u32MajorVersion: u32,
    u32MinorVersion: u32,
    u32MinInputConnections: u32,
    u32MaxInputConnections: u32,
    u32MinOutputConnections: u32,
    u32MaxOutputConnections: u32,
    u32MaxInstances: u32,
    u32NumAPOInterfaces: u32,
    iidAPOInterfaceList: [GUID; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UNCOMPRESSED_AUDIO_FORMAT {
    guidFormatType: GUID,
    dwSamplesPerFrame: u32,
    dwBytesPerSampleContainer: u32,
    dwValidBitsPerSample: u32,
    fFramesPerSecond: f32,
    dwChannelMask: u32,
}

#[repr(C)]
struct IAudioMediaTypeVtbl {
    QueryInterface: *const c_void,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    IsCompressedFormat: *const c_void,
    IsEqual: *const c_void,
    GetAudioFormat: *const c_void,
    GetUncompressedAudioFormat:
        unsafe extern "system" fn(*mut c_void, *mut UNCOMPRESSED_AUDIO_FORMAT) -> HRESULT,
}

#[repr(C)]
struct APO_CONNECTION_DESCRIPTOR {
    Type: u32,
    pBuffer: usize,
    u32MaxFrameCount: u32,
    pFormat: *mut c_void,
    u32Signature: u32,
}

#[repr(C)]
struct APO_CONNECTION_PROPERTY {
    pBuffer: usize,
    u32ValidFrameCount: u32,
    u32BufferFlags: u32,
    u32Signature: u32,
}

unsafe fn query_uncompressed_format(p_fmt: *mut c_void) -> Option<UNCOMPRESSED_AUDIO_FORMAT> {
    if p_fmt.is_null() {
        return None;
    }
    let vtbl = unsafe { *(p_fmt as *const *const IAudioMediaTypeVtbl) };
    let mut fmt = UNCOMPRESSED_AUDIO_FORMAT {
        guidFormatType: IID_IUNKNOWN,
        dwSamplesPerFrame: 0,
        dwBytesPerSampleContainer: 0,
        dwValidBitsPerSample: 0,
        fFramesPerSecond: 0.0,
        dwChannelMask: 0,
    };
    let hr = unsafe { ((*vtbl).GetUncompressedAudioFormat)(p_fmt, &mut fmt) };
    if hr == S_OK { Some(fmt) } else { None }
}

fn is_supported_format(fmt: &UNCOMPRESSED_AUDIO_FORMAT) -> bool {
    fmt.guidFormatType == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        && fmt.dwBytesPerSampleContainer == 4
        && fmt.dwSamplesPerFrame >= 1
        && fmt.dwSamplesPerFrame <= MAX_CHANNELS as u32
        && fmt.fFramesPerSecond >= 8_000.0
        && fmt.fFramesPerSecond <= 192_000.0
}

// ---------------------------------------------------------------------------
// OpenGearApo COM object (multi-vtable layout)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IAudioProcessingObjectVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    Reset: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    GetLatency: unsafe extern "system" fn(*mut c_void, *mut i64) -> HRESULT,
    GetRegistrationProperties:
        unsafe extern "system" fn(*mut c_void, *mut *mut APO_REG_PROPERTIES) -> HRESULT,
    Initialize: unsafe extern "system" fn(*mut c_void, u32, *const u8) -> HRESULT,
    IsInputFormatSupported: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT,
    IsOutputFormatSupported: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT,
    GetInputChannelCount: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
}

#[repr(C)]
struct IAudioProcessingObjectRTVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    APOProcess: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const *const APO_CONNECTION_PROPERTY,
        u32,
        *mut *mut APO_CONNECTION_PROPERTY,
    ),
    CalcInputFrames: unsafe extern "system" fn(*mut c_void, u32) -> u32,
    CalcOutputFrames: unsafe extern "system" fn(*mut c_void, u32) -> u32,
}

#[repr(C)]
struct IAudioProcessingObjectConfigVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    LockForProcess: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const *const APO_CONNECTION_DESCRIPTOR,
        u32,
        *const *const APO_CONNECTION_DESCRIPTOR,
    ) -> HRESULT,
    UnlockForProcess: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
struct IAudioSystemEffects2Vtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    GetEffectsList:
        unsafe extern "system" fn(*mut c_void, *mut *mut GUID, *mut u32, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct IUnknownVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct OpenGearApo {
    vtbl_apo: *const IAudioProcessingObjectVtbl,
    vtbl_rt: *const IAudioProcessingObjectRTVtbl,
    vtbl_cfg: *const IAudioProcessingObjectConfigVtbl,
    vtbl_fx2: *const IAudioSystemEffects2Vtbl,
    vtbl_nd_unk: *const IUnknownVtbl,
    /// Controlling outer `IUnknown` when created via COM aggregation by `audiodg.exe` (non-owning).
    p_outer: *mut c_void,
    ref_count: AtomicU32,
    channels: u32,
    sample_rate: f32,
    dsp: VoiceDspChain,
    last_seq: u32,
    shm_handle: *mut c_void,
    shm_view: *mut u8,
    shm_writable: bool,
    poll_counter: u32,
}

impl OpenGearApo {
    fn new(p_outer: *mut c_void) -> *mut Self {
        DLL_LOCK_COUNT.fetch_add(1, Ordering::AcqRel);
        let mut apo = Box::new(Self {
            vtbl_apo: &APO_VTBL,
            vtbl_rt: &APO_RT_VTBL,
            vtbl_cfg: &APO_CFG_VTBL,
            vtbl_fx2: &APO_FX2_VTBL,
            vtbl_nd_unk: &ND_UNK_VTBL,
            p_outer,
            ref_count: AtomicU32::new(1),
            channels: 1,
            sample_rate: 48_000.0,
            dsp: VoiceDspChain::new(48_000.0),
            last_seq: u32::MAX,
            shm_handle: std::ptr::null_mut(),
            shm_view: std::ptr::null_mut(),
            shm_writable: false,
            poll_counter: 0,
        });
        apo.try_open_shm();
        apo.load_initial_file();
        Box::into_raw(apo)
    }

    fn try_open_shm(&mut self) {
        if !self.shm_view.is_null() {
            return;
        }
        let name = SHM_NAME;
        let mut writable = true;
        let mut h = unsafe { OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, 0, name.as_ptr()) };
        if h.is_null() {
            writable = false;
            h = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
        }
        if h.is_null() {
            return;
        }
        let access = if writable {
            FILE_MAP_READ | FILE_MAP_WRITE
        } else {
            FILE_MAP_READ
        };
        let view = unsafe { MapViewOfFile(h, access, 0, 0, std::mem::size_of::<VoiceDspParams>()) };
        if view.is_null() {
            unsafe {
                CloseHandle(h);
            }
            return;
        }
        self.shm_handle = h;
        self.shm_view = view as *mut u8;
        self.shm_writable = writable;
    }

    #[inline]
    fn bump_heartbeat(&mut self) {
        if self.shm_writable && !self.shm_view.is_null() {
            let ptr = unsafe { (self.shm_view as *const AtomicU32).add(HEARTBEAT_WORD) };
            unsafe {
                (*ptr).fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn load_initial_file(&mut self) {
        let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
        let path = std::path::PathBuf::from(base)
            .join("OpenGear")
            .join("voice_apo.bin");
        if let Ok(bytes) = std::fs::read(path)
            && let Some(p) = VoiceDspParams::from_bytes(&bytes)
        {
            self.last_seq = p.seq;
            self.dsp.update_params(p);
        }
    }

    /// Lock-free refresh from shared memory (zero heap allocations on RT thread).
    #[inline]
    fn poll_shared_params(&mut self) {
        if self.shm_view.is_null() {
            // Retry opening shared memory roughly once per second (~100 buffers of 10 ms)
            self.poll_counter = self.poll_counter.wrapping_add(1);
            if self.poll_counter.is_multiple_of(100) {
                self.try_open_shm();
            }
            return;
        }
        if let Some((seq, p)) = unsafe { read_published_params(self.shm_view, self.last_seq) } {
            self.last_seq = seq;
            self.dsp.update_params(p);
        }
    }
}

/// Seqlock reader for the block `OpenGear.exe` publishes (atomic word loads: another process
/// rewrites it). Returns `None` while it is being written, if `seq` was already applied, or on a
/// torn read (retried on the next buffer).
///
/// # Safety
/// `view` must point to at least `PARAMS_WORDS` readable, 4-byte aligned `u32` words.
unsafe fn read_published_params(view: *const u8, last_seq: u32) -> Option<(u32, VoiceDspParams)> {
    let words = view as *const AtomicU32;
    let seq = unsafe { (*words.add(SEQ_WORD)).load(Ordering::Acquire) };
    if seq & 1 != 0 || seq == last_seq {
        return None;
    }
    let mut buf = [0u8; PARAMS_WORDS * 4];
    for i in 0..PARAMS_WORDS {
        let w = unsafe { (*words.add(i)).load(Ordering::Relaxed) };
        buf[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    fence(Ordering::Acquire);
    if unsafe { (*words.add(SEQ_WORD)).load(Ordering::Relaxed) } != seq {
        return None;
    }
    VoiceDspParams::from_bytes(&buf).map(|p| (seq, p))
}

impl Drop for OpenGearApo {
    fn drop(&mut self) {
        if !self.shm_view.is_null() {
            unsafe {
                UnmapViewOfFile(self.shm_view as *const c_void);
            }
        }
        if !self.shm_handle.is_null() {
            unsafe {
                CloseHandle(self.shm_handle);
            }
        }
        DLL_LOCK_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
}

#[inline]
unsafe fn from_offset(this: *mut c_void, byte_offset: usize) -> *mut OpenGearApo {
    unsafe { (this as *mut u8).sub(byte_offset) as *mut OpenGearApo }
}

/// Non-delegating QueryInterface (called by controlling outer `IUnknown` or when non-aggregated).
unsafe fn nd_qi_impl(obj: *mut OpenGearApo, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { *riid };
    let is_unk = iid == IID_IUNKNOWN;
    let ptr = if is_unk {
        unsafe { &mut (*obj).vtbl_nd_unk as *mut _ as *mut c_void }
    } else if iid == IID_IAPO {
        unsafe { &mut (*obj).vtbl_apo as *mut _ as *mut c_void }
    } else if iid == IID_IAPO_RT {
        unsafe { &mut (*obj).vtbl_rt as *mut _ as *mut c_void }
    } else if iid == IID_IAPO_CFG {
        unsafe { &mut (*obj).vtbl_cfg as *mut _ as *mut c_void }
    } else if iid == IID_IAUDIO_SYSTEM_EFFECTS || iid == IID_IAUDIO_SYSTEM_EFFECTS2 {
        unsafe { &mut (*obj).vtbl_fx2 as *mut _ as *mut c_void }
    } else {
        unsafe {
            *ppv = std::ptr::null_mut();
        }
        return E_NOINTERFACE;
    };
    unsafe {
        let outer = (*obj).p_outer;
        if !is_unk && !outer.is_null() {
            // Aggregated non-IUnknown interfaces delegate Release() to p_outer,
            // so QueryInterface MUST AddRef() p_outer to keep refcounts balanced.
            let vtbl = *(outer as *const *const IUnknownVtbl);
            ((*vtbl).AddRef)(outer);
        } else {
            (*obj).ref_count.fetch_add(1, Ordering::Relaxed);
        }
        *ppv = ptr;
    }
    S_OK
}

unsafe fn nd_addref_impl(obj: *mut OpenGearApo) -> u32 {
    unsafe { (*obj).ref_count.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe fn nd_release_impl(obj: *mut OpenGearApo) -> u32 {
    let prev = unsafe { (*obj).ref_count.fetch_sub(1, Ordering::Release) };
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe {
            drop(Box::from_raw(obj));
        }
        0
    } else {
        prev - 1
    }
}

/// Delegating IUnknown helpers (delegate to `p_outer` when aggregated by `audiodg.exe`).
unsafe fn apo_qi_impl(obj: *mut OpenGearApo, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let outer = unsafe { (*obj).p_outer };
    if !outer.is_null() {
        let vtbl = unsafe { *(outer as *const *const IUnknownVtbl) };
        return unsafe { ((*vtbl).QueryInterface)(outer, riid, ppv) };
    }
    unsafe { nd_qi_impl(obj, riid, ppv) }
}

unsafe fn apo_addref_impl(obj: *mut OpenGearApo) -> u32 {
    let outer = unsafe { (*obj).p_outer };
    if !outer.is_null() {
        let vtbl = unsafe { *(outer as *const *const IUnknownVtbl) };
        return unsafe { ((*vtbl).AddRef)(outer) };
    }
    unsafe { nd_addref_impl(obj) }
}

unsafe fn apo_release_impl(obj: *mut OpenGearApo) -> u32 {
    let outer = unsafe { (*obj).p_outer };
    if !outer.is_null() {
        let vtbl = unsafe { *(outer as *const *const IUnknownVtbl) };
        return unsafe { ((*vtbl).Release)(outer) };
    }
    unsafe { nd_release_impl(obj) }
}

// Primary interface thunks (offset 0)
unsafe extern "system" fn apo_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    unsafe { apo_qi_impl(this as *mut OpenGearApo, riid, ppv) }
}
unsafe extern "system" fn apo_addref(this: *mut c_void) -> u32 {
    unsafe { apo_addref_impl(this as *mut OpenGearApo) }
}
unsafe extern "system" fn apo_release(this: *mut c_void) -> u32 {
    unsafe { apo_release_impl(this as *mut OpenGearApo) }
}
unsafe extern "system" fn apo_reset(this: *mut c_void) -> HRESULT {
    unsafe {
        (*(this as *mut OpenGearApo)).dsp.reset();
    }
    S_OK
}
unsafe extern "system" fn apo_get_latency(_this: *mut c_void, p_time: *mut i64) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    unsafe {
        *p_time = 0;
    }
    S_OK
}
unsafe extern "system" fn apo_get_reg_props(
    _this: *mut c_void,
    pp_props: *mut *mut APO_REG_PROPERTIES,
) -> HRESULT {
    if pp_props.is_null() {
        return E_POINTER;
    }
    let mem = unsafe { CoTaskMemAlloc(std::mem::size_of::<APO_REG_PROPERTIES>()) }
        as *mut APO_REG_PROPERTIES;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut props = APO_REG_PROPERTIES {
        clsid: CLSID_OPENGEAR_APO,
        Flags: 0x0F,
        szFriendlyName: [0; 256],
        szCopyrightInfo: [0; 256],
        u32MajorVersion: 1,
        u32MinorVersion: 0,
        u32MinInputConnections: 1,
        u32MaxInputConnections: 1,
        u32MinOutputConnections: 1,
        u32MaxOutputConnections: 1,
        u32MaxInstances: 0xFFFF_FFFF,
        u32NumAPOInterfaces: 1,
        iidAPOInterfaceList: [IID_IAPO],
    };
    for (i, c) in "OpenGear Voice DSP APO".encode_utf16().enumerate() {
        props.szFriendlyName[i] = c;
    }
    for (i, c) in "OpenGear Contributors".encode_utf16().enumerate() {
        props.szCopyrightInfo[i] = c;
    }
    unsafe {
        std::ptr::write(mem, props);
        *pp_props = mem;
    }
    S_OK
}
unsafe extern "system" fn apo_initialize(
    _this: *mut c_void,
    _cb: u32,
    _data: *const u8,
) -> HRESULT {
    S_OK
}
unsafe extern "system" fn apo_is_format_supported(
    _this: *mut c_void,
    _opposite: *mut c_void,
    requested: *mut c_void,
    supported: *mut *mut c_void,
) -> HRESULT {
    if requested.is_null() || supported.is_null() {
        return E_POINTER;
    }
    let Some(fmt) = (unsafe { query_uncompressed_format(requested) }) else {
        unsafe {
            *supported = std::ptr::null_mut();
        }
        return APOERR_FORMAT_NOT_SUPPORTED;
    };
    if is_supported_format(&fmt) {
        let vtbl = unsafe { *(requested as *const *const IAudioMediaTypeVtbl) };
        unsafe {
            ((*vtbl).AddRef)(requested);
            *supported = requested;
        }
        S_OK
    } else {
        unsafe {
            *supported = std::ptr::null_mut();
        }
        APOERR_FORMAT_NOT_SUPPORTED
    }
}
unsafe extern "system" fn apo_get_input_channels(this: *mut c_void, p_ch: *mut u32) -> HRESULT {
    if p_ch.is_null() {
        return E_POINTER;
    }
    unsafe {
        *p_ch = (*(this as *mut OpenGearApo)).channels;
    }
    S_OK
}

// Secondary interface thunks: IAudioProcessingObjectRT (offset = ptr size)
const OFF_RT: usize = std::mem::size_of::<*const c_void>();
const OFF_CFG: usize = 2 * std::mem::size_of::<*const c_void>();
const OFF_FX2: usize = 3 * std::mem::size_of::<*const c_void>();
const OFF_ND_UNK: usize = 4 * std::mem::size_of::<*const c_void>();

unsafe extern "system" fn nd_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    unsafe { nd_qi_impl(from_offset(this, OFF_ND_UNK), riid, ppv) }
}
unsafe extern "system" fn nd_addref(this: *mut c_void) -> u32 {
    unsafe { nd_addref_impl(from_offset(this, OFF_ND_UNK)) }
}
unsafe extern "system" fn nd_release(this: *mut c_void) -> u32 {
    unsafe { nd_release_impl(from_offset(this, OFF_ND_UNK)) }
}

static ND_UNK_VTBL: IUnknownVtbl = IUnknownVtbl {
    QueryInterface: nd_qi,
    AddRef: nd_addref,
    Release: nd_release,
};

unsafe extern "system" fn rt_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    unsafe { apo_qi_impl(from_offset(this, OFF_RT), riid, ppv) }
}
unsafe extern "system" fn rt_addref(this: *mut c_void) -> u32 {
    unsafe { apo_addref_impl(from_offset(this, OFF_RT)) }
}
unsafe extern "system" fn rt_release(this: *mut c_void) -> u32 {
    unsafe { apo_release_impl(from_offset(this, OFF_RT)) }
}
unsafe extern "system" fn rt_process(
    this: *mut c_void,
    num_in: u32,
    pp_in: *const *const APO_CONNECTION_PROPERTY,
    num_out: u32,
    pp_out: *mut *mut APO_CONNECTION_PROPERTY,
) {
    if num_in == 0 || num_out == 0 || pp_in.is_null() || pp_out.is_null() {
        return;
    }
    let obj = unsafe { &mut *from_offset(this, OFF_RT) };
    let in_conn = unsafe { &*(*pp_in) };
    let out_conn = unsafe { &mut *(*pp_out) };

    let frames = in_conn.u32ValidFrameCount as usize;
    let ch = (obj.channels as usize).clamp(1, MAX_CHANNELS);
    let total_samples = frames.saturating_mul(ch);
    out_conn.u32ValidFrameCount = in_conn.u32ValidFrameCount;
    out_conn.u32BufferFlags = in_conn.u32BufferFlags;

    if total_samples == 0 || in_conn.pBuffer == 0 || out_conn.pBuffer == 0 {
        return;
    }
    let src = in_conn.pBuffer as *const f32;
    let dst = out_conn.pBuffer as *mut f32;
    if src != dst {
        unsafe {
            std::ptr::copy_nonoverlapping(src, dst, total_samples);
        }
    }
    if in_conn.u32BufferFlags == BUFFER_VALID {
        obj.poll_shared_params();
        obj.bump_heartbeat();
        let slice = unsafe { std::slice::from_raw_parts_mut(dst, total_samples) };
        obj.dsp.process_interleaved_f32(slice, ch);
    }
}
unsafe extern "system" fn rt_calc_frames(_this: *mut c_void, frames: u32) -> u32 {
    frames
}

// IAudioProcessingObjectConfiguration (offset = 2 * ptr size)
unsafe extern "system" fn cfg_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    unsafe { apo_qi_impl(from_offset(this, OFF_CFG), riid, ppv) }
}
unsafe extern "system" fn cfg_addref(this: *mut c_void) -> u32 {
    unsafe { apo_addref_impl(from_offset(this, OFF_CFG)) }
}
unsafe extern "system" fn cfg_release(this: *mut c_void) -> u32 {
    unsafe { apo_release_impl(from_offset(this, OFF_CFG)) }
}
unsafe extern "system" fn cfg_lock_for_process(
    this: *mut c_void,
    num_in: u32,
    pp_in: *const *const APO_CONNECTION_DESCRIPTOR,
    num_out: u32,
    pp_out: *const *const APO_CONNECTION_DESCRIPTOR,
) -> HRESULT {
    if num_in != 1 || num_out != 1 || pp_in.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let desc = unsafe { &*(*pp_in) };
    let Some(fmt) = (unsafe { query_uncompressed_format(desc.pFormat) }) else {
        return APOERR_FORMAT_NOT_SUPPORTED;
    };
    if !is_supported_format(&fmt) {
        return APOERR_FORMAT_NOT_SUPPORTED;
    }
    let obj = unsafe { &mut *from_offset(this, OFF_CFG) };
    obj.channels = fmt.dwSamplesPerFrame;
    obj.sample_rate = fmt.fFramesPerSecond;
    obj.dsp.set_sample_rate(fmt.fFramesPerSecond);
    S_OK
}
unsafe extern "system" fn cfg_unlock_for_process(_this: *mut c_void) -> HRESULT {
    S_OK
}

// IAudioSystemEffects2 (offset = 3 * ptr size)
unsafe extern "system" fn fx2_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    unsafe { apo_qi_impl(from_offset(this, OFF_FX2), riid, ppv) }
}
unsafe extern "system" fn fx2_addref(this: *mut c_void) -> u32 {
    unsafe { apo_addref_impl(from_offset(this, OFF_FX2)) }
}
unsafe extern "system" fn fx2_release(this: *mut c_void) -> u32 {
    unsafe { apo_release_impl(from_offset(this, OFF_FX2)) }
}
unsafe extern "system" fn fx2_get_effects_list(
    _this: *mut c_void,
    pp_ids: *mut *mut GUID,
    pc_effects: *mut u32,
    _event: *mut c_void,
) -> HRESULT {
    if !pp_ids.is_null() {
        unsafe {
            *pp_ids = std::ptr::null_mut();
        }
    }
    if !pc_effects.is_null() {
        unsafe {
            *pc_effects = 0;
        }
    }
    S_OK
}

static APO_VTBL: IAudioProcessingObjectVtbl = IAudioProcessingObjectVtbl {
    QueryInterface: apo_qi,
    AddRef: apo_addref,
    Release: apo_release,
    Reset: apo_reset,
    GetLatency: apo_get_latency,
    GetRegistrationProperties: apo_get_reg_props,
    Initialize: apo_initialize,
    IsInputFormatSupported: apo_is_format_supported,
    IsOutputFormatSupported: apo_is_format_supported,
    GetInputChannelCount: apo_get_input_channels,
};

static APO_RT_VTBL: IAudioProcessingObjectRTVtbl = IAudioProcessingObjectRTVtbl {
    QueryInterface: rt_qi,
    AddRef: rt_addref,
    Release: rt_release,
    APOProcess: rt_process,
    CalcInputFrames: rt_calc_frames,
    CalcOutputFrames: rt_calc_frames,
};

static APO_CFG_VTBL: IAudioProcessingObjectConfigVtbl = IAudioProcessingObjectConfigVtbl {
    QueryInterface: cfg_qi,
    AddRef: cfg_addref,
    Release: cfg_release,
    LockForProcess: cfg_lock_for_process,
    UnlockForProcess: cfg_unlock_for_process,
};

static APO_FX2_VTBL: IAudioSystemEffects2Vtbl = IAudioSystemEffects2Vtbl {
    QueryInterface: fx2_qi,
    AddRef: fx2_addref,
    Release: fx2_release,
    GetEffectsList: fx2_get_effects_list,
};

// ---------------------------------------------------------------------------
// IClassFactory + DLL exports
// ---------------------------------------------------------------------------

#[repr(C)]
struct IClassFactoryVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    CreateInstance: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
    LockServer: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
}

#[repr(C)]
struct ClassFactory {
    vtbl: *const IClassFactoryVtbl,
}

unsafe extern "system" fn cf_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { *riid };
    if iid == IID_IUNKNOWN || iid == IID_ICLASSFACTORY {
        unsafe {
            *ppv = this;
        }
        S_OK
    } else {
        unsafe {
            *ppv = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }
}
unsafe extern "system" fn cf_addref(_this: *mut c_void) -> u32 {
    2
}
unsafe extern "system" fn cf_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn cf_create_instance(
    _this: *mut c_void,
    p_outer: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || riid.is_null() {
        return E_POINTER;
    }
    if !p_outer.is_null() && unsafe { *riid } != IID_IUNKNOWN {
        unsafe {
            *ppv = std::ptr::null_mut();
        }
        return CLASS_E_NOAGGREGATION;
    }
    let obj = OpenGearApo::new(p_outer);
    let hr = unsafe { nd_qi_impl(obj, riid, ppv) };
    unsafe {
        nd_release_impl(obj);
    }
    hr
}
unsafe extern "system" fn cf_lock_server(_this: *mut c_void, lock: i32) -> HRESULT {
    if lock != 0 {
        DLL_LOCK_COUNT.fetch_add(1, Ordering::AcqRel);
    } else {
        DLL_LOCK_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
    S_OK
}

static CF_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    QueryInterface: cf_qi,
    AddRef: cf_addref,
    Release: cf_release,
    CreateInstance: cf_create_instance,
    LockServer: cf_lock_server,
};

static mut CLASS_FACTORY: ClassFactory = ClassFactory { vtbl: &CF_VTBL };

/// Standard Windows COM in-proc server export.
///
/// # Safety
/// Called by Windows COM (`audiodg.exe`) with valid pointers to `rclsid`, `riid`, and `ppv`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    if unsafe { *rclsid } != CLSID_OPENGEAR_APO {
        unsafe {
            *ppv = std::ptr::null_mut();
        }
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = std::ptr::addr_of_mut!(CLASS_FACTORY) as *mut c_void;
    unsafe { cf_qi(cf, riid, ppv) }
}

/// Standard Windows COM unload check export.
///
/// # Safety
/// Called by Windows COM (`CoFreeUnusedLibraries`).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    if DLL_LOCK_COUNT.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct MockOuter {
        vtbl: *const IUnknownVtbl,
        refs: AtomicU32,
    }
    unsafe extern "system" fn mock_outer_qi(
        _this: *mut c_void,
        _riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        unsafe {
            *ppv = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }
    unsafe extern "system" fn mock_outer_addref(this: *mut c_void) -> u32 {
        unsafe {
            (*(this as *mut MockOuter))
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }
    }
    unsafe extern "system" fn mock_outer_release(this: *mut c_void) -> u32 {
        let prev = unsafe {
            (*(this as *mut MockOuter))
                .refs
                .fetch_sub(1, Ordering::Relaxed)
        };
        assert!(prev >= 1, "outer refcount underflowed (premature free)!");
        prev - 1
    }
    static MOCK_OUTER_VTBL: IUnknownVtbl = IUnknownVtbl {
        QueryInterface: mock_outer_qi,
        AddRef: mock_outer_addref,
        Release: mock_outer_release,
    };

    #[repr(C)]
    struct MockMediaType {
        vtbl: *const IAudioMediaTypeVtbl,
        refs: AtomicU32,
        fmt: UNCOMPRESSED_AUDIO_FORMAT,
    }
    unsafe extern "system" fn mock_mt_addref(this: *mut c_void) -> u32 {
        unsafe {
            (*(this as *mut MockMediaType))
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }
    }
    unsafe extern "system" fn mock_mt_release(this: *mut c_void) -> u32 {
        unsafe {
            (*(this as *mut MockMediaType))
                .refs
                .fetch_sub(1, Ordering::Relaxed)
                - 1
        }
    }
    unsafe extern "system" fn mock_mt_get_fmt(
        this: *mut c_void,
        out: *mut UNCOMPRESSED_AUDIO_FORMAT,
    ) -> HRESULT {
        unsafe {
            *out = (*(this as *mut MockMediaType)).fmt;
        }
        S_OK
    }
    #[test]
    fn seqlock_reader_skips_blocks_being_written_or_already_applied() {
        let p = VoiceDspParams {
            enabled: 1,
            seq: 4,
            gain_db: 6.0,
            ..Default::default()
        };
        let bytes = p.to_bytes();
        let words: [AtomicU32; PARAMS_WORDS] = std::array::from_fn(|i| {
            AtomicU32::new(u32::from_le_bytes([
                bytes[i * 4],
                bytes[i * 4 + 1],
                bytes[i * 4 + 2],
                bytes[i * 4 + 3],
            ]))
        });
        let view = words.as_ptr() as *const u8;

        words[SEQ_WORD].store(5, Ordering::Relaxed); // writer in progress
        assert!(unsafe { read_published_params(view, 0) }.is_none());

        words[SEQ_WORD].store(4, Ordering::Relaxed);
        let (seq, got) = unsafe { read_published_params(view, 0) }.expect("bloc stable");
        assert_eq!(seq, 4);
        assert_eq!(got.gain_db, 6.0);
        assert!(
            unsafe { read_published_params(view, 4) }.is_none(),
            "déjà appliqué"
        );
    }

    #[test]
    fn com_aggregation_and_full_audiodg_lifecycle_succeeds() {
        let mock_mt_vtbl = IAudioMediaTypeVtbl {
            QueryInterface: std::ptr::null(),
            AddRef: mock_mt_addref,
            Release: mock_mt_release,
            IsCompressedFormat: std::ptr::null(),
            IsEqual: std::ptr::null(),
            GetAudioFormat: std::ptr::null(),
            GetUncompressedAudioFormat: mock_mt_get_fmt,
        };
        let mut outer = MockOuter {
            vtbl: &MOCK_OUTER_VTBL,
            refs: AtomicU32::new(1),
        };
        let outer_ptr = &mut outer as *mut MockOuter as *mut c_void;

        // 1. DllGetClassObject
        let mut cf_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { DllGetClassObject(&CLSID_OPENGEAR_APO, &IID_ICLASSFACTORY, &mut cf_ptr) },
            S_OK
        );
        let cf_vtbl = unsafe { *(cf_ptr as *const *const IClassFactoryVtbl) };

        // 2. Aggregated CreateInstance (p_outer != NULL, riid == IID_IUnknown)
        let mut inner_unk: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                ((*cf_vtbl).CreateInstance)(cf_ptr, outer_ptr, &IID_IUNKNOWN, &mut inner_unk)
            },
            S_OK
        );
        assert_eq!(outer.refs.load(Ordering::Relaxed), 1);
        let nd_vtbl = unsafe { *(inner_unk as *const *const IUnknownVtbl) };

        // 3. Query IAudioProcessingObject -> AddRefs outer (1 -> 2), Release decrements outer (2 -> 1)
        let mut apo_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { ((*nd_vtbl).QueryInterface)(inner_unk, &IID_IAPO, &mut apo_ptr) },
            S_OK
        );
        assert_eq!(outer.refs.load(Ordering::Relaxed), 2);
        let apo_vtbl = unsafe { *(apo_ptr as *const *const IAudioProcessingObjectVtbl) };
        assert_eq!(
            unsafe { ((*apo_vtbl).Initialize)(apo_ptr, 0, std::ptr::null()) },
            S_OK
        );
        let mut latency = -1i64;
        assert_eq!(
            unsafe { ((*apo_vtbl).GetLatency)(apo_ptr, &mut latency) },
            S_OK
        );
        assert_eq!(latency, 0);

        let mut mt = MockMediaType {
            vtbl: &mock_mt_vtbl,
            refs: AtomicU32::new(1),
            fmt: UNCOMPRESSED_AUDIO_FORMAT {
                guidFormatType: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
                dwSamplesPerFrame: 1,
                dwBytesPerSampleContainer: 4,
                dwValidBitsPerSample: 32,
                fFramesPerSecond: 48_000.0,
                dwChannelMask: 4,
            },
        };
        let mt_ptr = &mut mt as *mut MockMediaType as *mut c_void;
        let mut supported: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                ((*apo_vtbl).IsInputFormatSupported)(
                    apo_ptr,
                    std::ptr::null_mut(),
                    mt_ptr,
                    &mut supported,
                )
            },
            S_OK
        );
        assert_eq!(supported, mt_ptr);
        assert_eq!(unsafe { ((*apo_vtbl).Release)(apo_ptr) }, 1);
        assert_eq!(outer.refs.load(Ordering::Relaxed), 1);

        // 4. Query IAudioProcessingObjectConfiguration -> LockForProcess
        let mut cfg_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { ((*nd_vtbl).QueryInterface)(inner_unk, &IID_IAPO_CFG, &mut cfg_ptr) },
            S_OK
        );
        let cfg_vtbl = unsafe { *(cfg_ptr as *const *const IAudioProcessingObjectConfigVtbl) };
        let desc = APO_CONNECTION_DESCRIPTOR {
            Type: 0,
            pBuffer: 0,
            u32MaxFrameCount: 480,
            pFormat: mt_ptr,
            u32Signature: 0,
        };
        let desc_ptr: *const APO_CONNECTION_DESCRIPTOR = &desc;
        assert_eq!(
            unsafe { ((*cfg_vtbl).LockForProcess)(cfg_ptr, 1, &desc_ptr, 1, &desc_ptr) },
            S_OK
        );
        assert_eq!(unsafe { ((*cfg_vtbl).Release)(cfg_ptr) }, 1);

        // 5. Query IAudioProcessingObjectRT -> APOProcess
        let mut rt_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { ((*nd_vtbl).QueryInterface)(inner_unk, &IID_IAPO_RT, &mut rt_ptr) },
            S_OK
        );
        let rt_vtbl = unsafe { *(rt_ptr as *const *const IAudioProcessingObjectRTVtbl) };
        let mut samples = [0.25f32; 480];
        let in_prop = APO_CONNECTION_PROPERTY {
            pBuffer: samples.as_mut_ptr() as usize,
            u32ValidFrameCount: 480,
            u32BufferFlags: BUFFER_VALID,
            u32Signature: 0,
        };
        let mut out_prop = APO_CONNECTION_PROPERTY {
            pBuffer: samples.as_mut_ptr() as usize,
            u32ValidFrameCount: 0,
            u32BufferFlags: 0,
            u32Signature: 0,
        };
        let in_ptr: *const APO_CONNECTION_PROPERTY = &in_prop;
        let mut out_ptr: *mut APO_CONNECTION_PROPERTY = &mut out_prop;
        unsafe {
            ((*rt_vtbl).APOProcess)(rt_ptr, 1, &in_ptr, 1, &mut out_ptr);
        }
        assert_eq!(out_prop.u32ValidFrameCount, 480);
        assert_eq!(unsafe { ((*rt_vtbl).Release)(rt_ptr) }, 1);

        // 6. Query IAudioSystemEffects2 -> GetEffectsList
        let mut fx2_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                ((*nd_vtbl).QueryInterface)(inner_unk, &IID_IAUDIO_SYSTEM_EFFECTS2, &mut fx2_ptr)
            },
            S_OK
        );
        let fx2_vtbl = unsafe { *(fx2_ptr as *const *const IAudioSystemEffects2Vtbl) };
        let mut eff_ids: *mut GUID = std::ptr::null_mut();
        let mut eff_cnt = 99u32;
        assert_eq!(
            unsafe {
                ((*fx2_vtbl).GetEffectsList)(
                    fx2_ptr,
                    &mut eff_ids,
                    &mut eff_cnt,
                    std::ptr::null_mut(),
                )
            },
            S_OK
        );
        assert_eq!(eff_cnt, 0);
        assert_eq!(unsafe { ((*fx2_vtbl).Release)(fx2_ptr) }, 1);

        // 7. Outer releases inner_unk -> cleanly destroys OpenGearApo
        assert_eq!(unsafe { ((*nd_vtbl).Release)(inner_unk) }, 0);
        assert_eq!(unsafe { DllCanUnloadNow() }, S_OK);
    }
}
