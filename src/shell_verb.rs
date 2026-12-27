//! COM `DropTarget` local server for Windows Explorer context-menu verbs.
//!
//! Explorer activates our registered CLSID via `LocalServer32`, creates our
//! `IDropTarget` instance, and delivers the entire selection in a single
//! `IDropTarget::Drop` call as `CF_HDROP` (`DROPFILES` + double-NUL UTF-16
//! list). This replaces static `%1` command invocations that spawned one
//! process per selected item.
#![cfg(windows)]

use std::cell::RefCell;
use std::ffi::{c_void, OsString};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

pub const COM_SERVER_FLAG: &str = "--com-server";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerbKind {
    Dialog,
    Recycle,
    Delete,
}

impl VerbKind {
    pub fn clsid(self) -> Guid {
        match self {
            Self::Dialog => Guid(
                0x2A78_21B3,
                0x9307,
                0x4DBB,
                [0x9A, 0xF0, 0xF2, 0x71, 0x6E, 0x22, 0xB6, 0x37],
            ),
            Self::Recycle => Guid(
                0xB677_B570,
                0x29D2,
                0x4BD8,
                [0x91, 0xF6, 0x48, 0x95, 0xE5, 0x4D, 0xAA, 0xB8],
            ),
            Self::Delete => Guid(
                0x8BBF_7D6E,
                0x160A,
                0x4099,
                [0xB3, 0xA3, 0x9A, 0x74, 0x27, 0x73, 0x86, 0xF7],
            ),
        }
    }

    pub fn clsid_str(self) -> &'static str {
        match self {
            Self::Dialog => "{2A7821B3-9307-4DBB-9AF0-F2716E22B637}",
            Self::Recycle => "{B677B570-29D2-4BD8-91F6-4895E54DAAB8}",
            Self::Delete => "{8BBF7D6E-160A-4099-B3A3-9A74277386F7}",
        }
    }

    pub fn arg(self) -> &'static str {
        match self {
            Self::Dialog => "dialog",
            Self::Recycle => "recycle",
            Self::Delete => "delete",
        }
    }

    pub fn from_arg(s: &str) -> Option<Self> {
        match s {
            "dialog" => Some(Self::Dialog),
            "recycle" => Some(Self::Recycle),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

type Hresult = i32;
type Ptr = *mut c_void;
type DropResult = Rc<RefCell<Option<Result<Vec<PathBuf>, Hresult>>>>;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

const IID_IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ICLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_IDROP_TARGET: Guid = Guid(0x0000_0122, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

const S_OK: Hresult = 0;
const E_NOINTERFACE: Hresult = 0x8000_4002_u32 as i32;
const E_POINTER: Hresult = 0x8000_4003_u32 as i32;
const E_INVALIDARG: Hresult = 0x8007_0057_u32 as i32;
const CLASS_E_NOAGGREGATION: Hresult = 0x8004_0110_u32 as i32;

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
const CLSCTX_LOCAL_SERVER: u32 = 0x4;
const REGCLS_SINGLEUSE: u32 = 0;

const DROPEFFECT_COPY: u32 = 1;
const CF_HDROP: u16 = 15;
const DVASPECT_CONTENT: u32 = 1;
const TYMED_HGLOBAL: u32 = 1;
const CFSTR_SHELLIDLIST: &[u16] = &[
    b'S' as u16,
    b'h' as u16,
    b'e' as u16,
    b'l' as u16,
    b'l' as u16,
    b' ' as u16,
    b'I' as u16,
    b'D' as u16,
    b'L' as u16,
    b'i' as u16,
    b's' as u16,
    b't' as u16,
    b' ' as u16,
    b'A' as u16,
    b'r' as u16,
    b'r' as u16,
    b'a' as u16,
    b'y' as u16,
    0,
];
const CP_ACP: u32 = 0;
const WM_TIMER: u32 = 0x0113;

#[repr(C)]
#[derive(Clone, Copy)]
struct PointL {
    x: i32,
    y: i32,
}

#[repr(C)]
struct FormatEtc {
    cf_format: u16,
    ptd: Ptr,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct StgMedium {
    tymed: u32,
    union_ptr: Ptr,
    p_unk_for_release: Ptr,
}

#[repr(C)]
struct Msg {
    hwnd: Ptr,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: PointL,
    l_private: u32,
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: Ptr, flags: u32) -> Hresult;
    fn CoUninitialize();
    fn CoRegisterClassObject(
        rclsid: *const Guid,
        p_unk: Ptr,
        dw_cls_context: u32,
        flags: u32,
        lpdw_register: *mut u32,
    ) -> Hresult;
    fn CoRevokeClassObject(dw_register: u32) -> Hresult;
    fn ReleaseStgMedium(pmedium: *mut StgMedium);
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalLock(h_mem: Ptr) -> Ptr;
    fn GlobalUnlock(h_mem: Ptr) -> i32;
    fn GlobalSize(h_mem: Ptr) -> usize;
    fn MultiByteToWideChar(
        code_page: u32,
        dw_flags: u32,
        lp_multi_byte_str: *const u8,
        cb_multi_byte: i32,
        lp_wide_char_str: *mut u16,
        cch_wide_char: i32,
    ) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn SetTimer(hwnd: Ptr, n_id_event: usize, u_elapse: u32, lp_timer_func: Ptr) -> usize;
    fn KillTimer(hwnd: Ptr, u_id_event: usize) -> i32;
    fn GetMessageW(
        lp_msg: *mut Msg,
        hwnd: Ptr,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const Msg) -> i32;
    fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    fn PostQuitMessage(n_exit_code: i32);
    fn RegisterClipboardFormatW(name: *const u16) -> u16;
}

#[link(name = "shell32")]
extern "system" {
    fn SHGetPathFromIDListEx(pidl: Ptr, path: *mut u16, capacity: u32, flags: u32) -> i32;
    fn ILCombine(pidl1: Ptr, pidl2: Ptr) -> Ptr;
    fn ILFree(pidl: Ptr);
}

/// Parse a `CF_HDROP` (`DROPFILES` + double-NUL list) buffer into `PathBuf`s.
///
/// Supports `fWide != 0` (UTF-16LE, lossless for unpaired surrogates and
/// paths longer than `MAX_PATH`) as well as `fWide == 0` (ANSI code page).
/// Returns an empty `Vec` for malformed/out-of-bounds headers.
pub fn parse_hdrop(buf: &[u8]) -> Vec<PathBuf> {
    parse_hdrop_checked(buf).unwrap_or_default()
}

#[path = "shell_ext/src/selection.rs"]
mod selection;
#[cfg(test)]
use selection::pidl_within_buf;

unsafe fn parse_cida_paths(buf: &[u8]) -> Option<Vec<PathBuf>> {
    let mut wide = vec![0u16; selection::MAX_PATH_UNITS + 1];
    let mut budget = selection::Budget::default();
    selection::resolve_cida(buf, |parent, child| {
        // SAFETY: the shared validator checked both PIDLs and their
        // terminators before dispatch. The input outlives this closure.
        let full = ILCombine(parent.as_ptr() as Ptr, child.as_ptr() as Ptr);
        if full.is_null() {
            return None;
        }
        let ok = SHGetPathFromIDListEx(full, wide.as_mut_ptr(), wide.len() as u32, 0) != 0;
        ILFree(full);
        if !ok {
            return None;
        }
        let len = wide.iter().position(|u| *u == 0)?;
        if len == 0 {
            return None;
        }
        budget.add_units(len)?;
        Some(PathBuf::from(OsString::from_wide(&wide[..len])))
    })
}

unsafe fn shellidlist_paths(data_obj: Ptr) -> Option<Vec<PathBuf>> {
    let format = RegisterClipboardFormatW(CFSTR_SHELLIDLIST.as_ptr());
    if format == 0 {
        return None;
    }
    let fmt = FormatEtc {
        cf_format: format,
        ptd: std::ptr::null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };
    let mut medium = StgMedium {
        tymed: 0,
        union_ptr: std::ptr::null_mut(),
        p_unk_for_release: std::ptr::null_mut(),
    };
    let vtbl = *(data_obj as *const *const usize);
    let get_data: unsafe extern "system" fn(Ptr, *const FormatEtc, *mut StgMedium) -> Hresult =
        std::mem::transmute_copy::<usize, _>(&*vtbl.add(3));
    let hr = get_data(data_obj, &fmt, &mut medium);
    if hr < 0 {
        return None;
    }
    if medium.tymed != TYMED_HGLOBAL || medium.union_ptr.is_null() {
        // IDataObject owns the medium after a successful GetData call.
        ReleaseStgMedium(&mut medium);
        return None;
    }
    let size = GlobalSize(medium.union_ptr);
    let ptr = if size > selection::MAX_MEDIUM_BYTES {
        std::ptr::null()
    } else {
        GlobalLock(medium.union_ptr) as *const u8
    };
    let result = if !ptr.is_null() && size >= 8 {
        let buf = std::slice::from_raw_parts(ptr, size);
        parse_cida_paths(buf).filter(|v| selection::complete(v, v.len()))
    } else {
        None
    };
    if !ptr.is_null() {
        GlobalUnlock(medium.union_ptr);
    }
    ReleaseStgMedium(&mut medium);
    result
}

fn ansi_bytes_to_path(bytes: &[u8]) -> Option<PathBuf> {
    const MB_ERR_INVALID_CHARS: u32 = 8;
    let len = i32::try_from(bytes.len()).ok()?;
    if len == 0 {
        return None;
    }
    // SAFETY: Valid slice and length; MultiByteToWideChar queries required UTF-16 buffer length.
    let needed = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            len,
            std::ptr::null_mut(),
            0,
        )
    };
    if needed <= 0 || needed as usize > selection::MAX_PATH_UNITS {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: `wide` is allocated to `needed` u16 units.
    let written = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            len,
            wide.as_mut_ptr(),
            needed,
        )
    };
    if written != needed {
        return None;
    }
    wide.truncate(written as usize);
    Some(PathBuf::from(OsString::from_wide(&wide)))
}

fn parse_hdrop_checked(buf: &[u8]) -> Option<Vec<PathBuf>> {
    selection::parse_hdrop(buf, ansi_bytes_to_path)
}

#[repr(C)]
struct DropTargetVtbl {
    query_interface: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hresult,
    add_ref: unsafe extern "system" fn(Ptr) -> u32,
    release: unsafe extern "system" fn(Ptr) -> u32,
    drag_enter: unsafe extern "system" fn(Ptr, Ptr, u32, PointL, *mut u32) -> Hresult,
    drag_over: unsafe extern "system" fn(Ptr, u32, PointL, *mut u32) -> Hresult,
    drag_leave: unsafe extern "system" fn(Ptr) -> Hresult,
    drop: unsafe extern "system" fn(Ptr, Ptr, u32, PointL, *mut u32) -> Hresult,
}

#[repr(C)]
struct DropTargetObj {
    vtbl: *const DropTargetVtbl,
    refs: AtomicU32,
    result: DropResult,
}

static DROP_TARGET_VTBL: DropTargetVtbl = DropTargetVtbl {
    query_interface: drop_query_interface,
    add_ref: drop_add_ref,
    release: drop_release,
    drag_enter: drop_drag_enter,
    drag_over: drop_drag_over,
    drag_leave: drop_drag_leave,
    drop: drop_drop,
};

impl DropTargetObj {
    fn new_com(result: DropResult) -> Ptr {
        let obj = Box::new(Self {
            vtbl: &DROP_TARGET_VTBL,
            refs: AtomicU32::new(1),
            result,
        });
        Box::into_raw(obj) as Ptr
    }
}

unsafe extern "system" fn drop_query_interface(
    this: Ptr,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        *ppv = std::ptr::null_mut();
        return E_NOINTERFACE;
    }
    let iid = &*riid;
    if *iid == IID_IUNKNOWN || *iid == IID_IDROP_TARGET {
        *ppv = this;
        drop_add_ref(this);
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn drop_add_ref(this: Ptr) -> u32 {
    let obj = &*(this as *const DropTargetObj);
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn drop_release(this: Ptr) -> u32 {
    let obj = &*(this as *const DropTargetObj);
    let left = obj.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(this as *mut DropTargetObj));
    }
    left
}

unsafe extern "system" fn drop_drag_enter(
    _this: Ptr,
    _data_obj: Ptr,
    _key_state: u32,
    _pt: PointL,
    effect: *mut u32,
) -> Hresult {
    if !effect.is_null() {
        *effect = DROPEFFECT_COPY;
    }
    S_OK
}

unsafe extern "system" fn drop_drag_over(
    _this: Ptr,
    _key_state: u32,
    _pt: PointL,
    effect: *mut u32,
) -> Hresult {
    if !effect.is_null() {
        *effect = DROPEFFECT_COPY;
    }
    S_OK
}

unsafe extern "system" fn drop_drag_leave(_this: Ptr) -> Hresult {
    S_OK
}

/// Mirror the DLL's allowlist. A failed transfer (including E_OUTOFMEMORY)
/// is not proof that CF_HDROP is missing. Never substitute another selection.
fn hdrop_unavailable(hr: Hresult) -> bool {
    const DV_E_FORMATETC: Hresult = 0x8004_0064_u32 as i32;
    const DV_E_TYMED: Hresult = 0x8004_0069_u32 as i32;
    const DV_E_CLIPFORMAT: Hresult = 0x8004_006a_u32 as i32;
    matches!(hr, DV_E_FORMATETC | DV_E_TYMED | DV_E_CLIPFORMAT)
}

unsafe extern "system" fn drop_drop(
    this: Ptr,
    data_obj: Ptr,
    _key_state: u32,
    _pt: PointL,
    effect: *mut u32,
) -> Hresult {
    if !effect.is_null() {
        *effect = DROPEFFECT_COPY;
    }
    if data_obj.is_null() {
        PostQuitMessage(0);
        return E_POINTER;
    }

    let fmt = FormatEtc {
        cf_format: CF_HDROP,
        ptd: std::ptr::null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };
    let mut medium = StgMedium {
        tymed: 0,
        union_ptr: std::ptr::null_mut(),
        p_unk_for_release: std::ptr::null_mut(),
    };

    // IDataObject::GetData is slot 3 (after QI, AddRef, Release).
    let vtbl = *(data_obj as *const *const usize);
    let get_data: unsafe extern "system" fn(Ptr, *const FormatEtc, *mut StgMedium) -> Hresult =
        std::mem::transmute_copy::<usize, _>(&*vtbl.add(3));
    let hr = get_data(data_obj, &fmt, &mut medium);
    if hr < 0 {
        if let Some(paths) = hdrop_unavailable(hr)
            .then(|| shellidlist_paths(data_obj))
            .flatten()
        {
            let obj = &*(this as *const DropTargetObj);
            *obj.result.borrow_mut() = Some(Ok(paths));
            PostQuitMessage(0);
            return S_OK;
        }
        let obj = &*(this as *const DropTargetObj);
        *obj.result.borrow_mut() = Some(Err(hr));
        PostQuitMessage(0);
        return hr;
    }
    if medium.tymed != TYMED_HGLOBAL || medium.union_ptr.is_null() {
        ReleaseStgMedium(&mut medium);
        let obj = &*(this as *const DropTargetObj);
        *obj.result.borrow_mut() = Some(Err(E_INVALIDARG));
        PostQuitMessage(0);
        return E_INVALIDARG;
    }

    let size = GlobalSize(medium.union_ptr);
    let ptr = if size > selection::MAX_MEDIUM_BYTES {
        std::ptr::null()
    } else {
        GlobalLock(medium.union_ptr) as *const u8
    };
    let parsed = if !ptr.is_null() && size > 0 {
        let slice = std::slice::from_raw_parts(ptr, size);
        parse_hdrop_checked(slice).filter(|v| selection::complete(v, v.len()))
    } else {
        None
    };
    if !ptr.is_null() {
        GlobalUnlock(medium.union_ptr);
    }
    ReleaseStgMedium(&mut medium);

    let Some(paths) = parsed else {
        // A present but malformed primary format is not permission to
        // substitute a different selection from a secondary format.
        let obj = &*(this as *const DropTargetObj);
        *obj.result.borrow_mut() = Some(Err(E_INVALIDARG));
        PostQuitMessage(0);
        return E_INVALIDARG;
    };
    let obj = &*(this as *const DropTargetObj);
    *obj.result.borrow_mut() = Some(Ok(paths));
    PostQuitMessage(0);
    S_OK
}

#[repr(C)]
struct ClassFactoryVtbl {
    query_interface: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hresult,
    add_ref: unsafe extern "system" fn(Ptr) -> u32,
    release: unsafe extern "system" fn(Ptr) -> u32,
    create_instance: unsafe extern "system" fn(Ptr, Ptr, *const Guid, *mut Ptr) -> Hresult,
    lock_server: unsafe extern "system" fn(Ptr, i32) -> Hresult,
}

#[repr(C)]
struct ClassFactoryObj {
    vtbl: *const ClassFactoryVtbl,
    refs: AtomicU32,
    result: DropResult,
}

static CLASS_FACTORY_VTBL: ClassFactoryVtbl = ClassFactoryVtbl {
    query_interface: cf_query_interface,
    add_ref: cf_add_ref,
    release: cf_release,
    create_instance: cf_create_instance,
    lock_server: cf_lock_server,
};

impl ClassFactoryObj {
    fn new_com(result: DropResult) -> Ptr {
        let obj = Box::new(Self {
            vtbl: &CLASS_FACTORY_VTBL,
            refs: AtomicU32::new(1),
            result,
        });
        Box::into_raw(obj) as Ptr
    }
}

unsafe extern "system" fn cf_query_interface(
    this: Ptr,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        *ppv = std::ptr::null_mut();
        return E_NOINTERFACE;
    }
    let iid = &*riid;
    if *iid == IID_IUNKNOWN || *iid == IID_ICLASS_FACTORY {
        *ppv = this;
        cf_add_ref(this);
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn cf_add_ref(this: Ptr) -> u32 {
    let obj = &*(this as *const ClassFactoryObj);
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn cf_release(this: Ptr) -> u32 {
    let obj = &*(this as *const ClassFactoryObj);
    let left = obj.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(this as *mut ClassFactoryObj));
    }
    left
}

unsafe extern "system" fn cf_create_instance(
    this: Ptr,
    outer: Ptr,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let factory = &*(this as *const ClassFactoryObj);
    let target = DropTargetObj::new_com(Rc::clone(&factory.result));
    let hr = drop_query_interface(target, riid, ppv);
    drop_release(target);
    hr
}

unsafe extern "system" fn cf_lock_server(_this: Ptr, _lock: i32) -> Hresult {
    S_OK
}

/// Register a single-use COM `DropTarget` class object for `kind`, pump the
/// STA message loop until `Drop` arrives or `wait` elapses, and return the
/// dropped paths (or an empty `Vec` on timeout).
pub fn serve_once(kind: VerbKind, wait: Duration) -> io::Result<Vec<PathBuf>> {
    // SAFETY: STA initialization for this thread, balanced by CoUninitialize below.
    let hr = unsafe {
        CoInitializeEx(
            std::ptr::null_mut(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        )
    };
    if hr < 0 {
        return Err(io::Error::other(format!(
            "CoInitializeEx failed: {:#010x}",
            hr as u32
        )));
    }

    struct CoUninit;
    impl Drop for CoUninit {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _co = CoUninit;

    let result: DropResult = Rc::new(RefCell::new(None));
    let factory = ClassFactoryObj::new_com(Rc::clone(&result));
    let clsid = kind.clsid();
    let mut cookie: u32 = 0;

    // SAFETY: valid CLSID, live IClassFactory pointer, out cookie.
    let hr = unsafe {
        CoRegisterClassObject(
            &clsid,
            factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_SINGLEUSE,
            &mut cookie,
        )
    };
    unsafe { cf_release(factory) };
    if hr < 0 {
        return Err(io::Error::other(format!(
            "CoRegisterClassObject failed: {:#010x}",
            hr as u32
        )));
    }

    struct Revoke(u32);
    impl Drop for Revoke {
        fn drop(&mut self) {
            unsafe {
                let _ = CoRevokeClassObject(self.0);
            }
        }
    }
    let _revoke = Revoke(cookie);

    let wait_ms = wait.as_millis().clamp(1, u32::MAX as u128) as u32;
    // SAFETY: thread-level timer with null HWND.
    let timer_id = unsafe { SetTimer(std::ptr::null_mut(), 0, wait_ms, std::ptr::null_mut()) };
    if timer_id == 0 {
        return Err(io::Error::other("SetTimer failed"));
    }

    let mut msg = Msg {
        hwnd: std::ptr::null_mut(),
        message: 0,
        w_param: 0,
        l_param: 0,
        time: 0,
        pt: PointL { x: 0, y: 0 },
        l_private: 0,
    };

    loop {
        // SAFETY: valid Msg pointer, all messages for this thread.
        let ret = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if ret < 0 {
            return Err(io::Error::other("GetMessageW failed"));
        }
        if ret == 0 {
            break;
        }
        if msg.message == WM_TIMER && msg.hwnd.is_null() && msg.w_param == timer_id {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if timer_id != 0 {
        unsafe {
            let _ = KillTimer(std::ptr::null_mut(), timer_id);
        }
    }

    let outcome = result.borrow_mut().take();
    match outcome {
        Some(Ok(paths)) => {
            crate::batch::validate_input(&paths)?;
            Ok(paths)
        }
        Some(Err(hr)) => Err(io::Error::other(format!(
            "Explorer selection rejected: {:#010x}",
            hr as u32
        ))),
        None => Err(io::Error::other("Explorer did not provide a selection")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_only_for_unavailable_hdrop_not_a_failed_transfer() {
        for hr in [0x8004_0064_u32, 0x8004_0069, 0x8004_006a] {
            assert!(hdrop_unavailable(hr as i32));
        }
        for hr in [
            0x8007_000e_u32 as i32,
            0x8000_4005_u32 as i32,
            E_POINTER,
            E_INVALIDARG,
            S_OK,
        ] {
            assert!(!hdrop_unavailable(hr));
        }
    }

    fn build_hdrop(p_files: u32, f_wide: i32, payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&p_files.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes()); // pt.x
        buf.extend_from_slice(&0i32.to_le_bytes()); // pt.y
        buf.extend_from_slice(&0i32.to_le_bytes()); // fNC
        buf.extend_from_slice(&f_wide.to_le_bytes());
        buf.extend_from_slice(payload);
        buf
    }

    #[test]
    fn parse_hdrop_wide_roundtrip() {
        let long_path: String = format!(r"C:\test\{}", "a".repeat(300));
        let mut units: Vec<u16> = Vec::new();
        // 1. Normal path
        units.extend(r"C:\test\one.txt".encode_utf16());
        units.push(0);
        // 2. > MAX_PATH (300+ chars)
        units.extend(long_path.encode_utf16());
        units.push(0);
        // 3. Unpaired surrogate 0xD800
        units.extend(r"C:\test\bad_".encode_utf16());
        units.push(0xD800);
        units.extend(".bin".encode_utf16());
        units.push(0);
        // Double NUL terminator
        units.push(0);

        let payload: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        let buf = build_hdrop(20, 1, &payload);
        let parsed = parse_hdrop(&buf);

        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], PathBuf::from(r"C:\test\one.txt"));
        assert_eq!(parsed[1], PathBuf::from(&long_path));
        let expected_surrogate: Vec<u16> = r"C:\test\bad_"
            .encode_utf16()
            .chain(std::iter::once(0xD800))
            .chain(".bin".encode_utf16())
            .collect();
        assert_eq!(
            parsed[2],
            PathBuf::from(OsString::from_wide(&expected_surrogate))
        );
    }

    #[test]
    fn parse_hdrop_rejects_garbage() {
        assert!(parse_hdrop(&[]).is_empty());
        assert!(parse_hdrop(&[0u8; 10]).is_empty());

        // pFiles past end of buffer
        let bad_offset = build_hdrop(999, 1, &[0, 0, 0, 0]);
        assert!(parse_hdrop(&bad_offset).is_empty());

        // Truncated ANSI list without double NUL
        let bad_ansi = build_hdrop(20, 0, b"C:\\a.txt");
        assert!(parse_hdrop(&bad_ansi).is_empty());

        // Missing trailing NUL after first entry
        let truncated: Vec<u8> = r"C:\a.txt"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let no_nul = build_hdrop(20, 1, &truncated);
        assert!(parse_hdrop(&no_nul).is_empty());
    }

    #[test]
    fn parse_hdrop_ansi_roundtrip() {
        let ansi = build_hdrop(20, 0, b"C:\\a.txt\0C:\\b.txt\0\0");
        assert_eq!(
            parse_hdrop(&ansi),
            vec![PathBuf::from(r"C:\a.txt"), PathBuf::from(r"C:\b.txt")]
        );
    }

    #[test]
    fn drive_root_in_hdrop_decodes_cleanly_and_is_rejected_by_selection_complete() {
        let mut units: Vec<u16> = r"C:\".encode_utf16().collect();
        units.push(0);
        units.push(0);
        let payload: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        let buf = build_hdrop(20, 1, &payload);
        let parsed = parse_hdrop(&buf);
        assert_eq!(parsed, vec![PathBuf::from(r"C:\")]);
        assert!(!selection::complete(&parsed, parsed.len()));

        let dir = vec![PathBuf::from(r"C:\dir")];
        assert!(selection::complete(&dir, dir.len()));
    }

    #[test]
    fn cfstr_shellidlist_constant_matches_windows_format_name() {
        let len = CFSTR_SHELLIDLIST.len() - 1;
        assert_eq!(CFSTR_SHELLIDLIST[len], 0);
        let decoded = String::from_utf16(&CFSTR_SHELLIDLIST[..len]).unwrap();
        assert_eq!(decoded, "Shell IDList Array");
    }

    #[test]
    fn pidl_bounds_validation_checks_terminator() {
        let valid = [4, 0, 1, 2, 0, 0];
        assert!(pidl_within_buf(&valid, 0));
        assert!(!pidl_within_buf(&valid, usize::MAX));
        let truncated = [4, 0, 1, 2];
        assert!(!pidl_within_buf(&truncated, 0));
        let bad_cb = [1, 0, 0, 0];
        assert!(!pidl_within_buf(&bad_cb, 0));
    }

    #[test]
    fn legacy_verb_routes_have_distinct_clsids_and_exact_arguments() {
        let routes = [VerbKind::Dialog, VerbKind::Recycle, VerbKind::Delete];
        for (i, &route) in routes.iter().enumerate() {
            assert_eq!(VerbKind::from_arg(route.arg()), Some(route));
            assert!(!routes[..i].iter().any(|r| r.clsid() == route.clsid()));
            let Guid(a, b, c, d) = route.clsid();
            let text = format!(
                "{{{a:08X}-{b:04X}-{c:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
            );
            assert_eq!(text, route.clsid_str());
        }
        assert_eq!(VerbKind::from_arg("zap_delete"), None);
    }

    #[test]
    fn cida_is_rejected_before_native_resolution_if_parent_offset_points_into_table() {
        let malformed = [1, 0, 0, 0, 4, 0, 0, 0, 12, 0, 0, 0, 0, 0];
        assert!(unsafe { parse_cida_paths(&malformed) }.is_none());
    }

    #[test]
    fn serve_once_times_out_without_drop() {
        let start = std::time::Instant::now();
        let res = serve_once(VerbKind::Delete, Duration::from_millis(200));
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("did not provide"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
