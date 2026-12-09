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
const CFSTR_SHELLIDLIST: &[u16] = &[67, 70, 95, 83, 72, 69, 76, 76, 73, 68, 76, 73, 83, 84, 0];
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
    fn SHGetPathFromIDListW(pidl: Ptr, path: *mut u16) -> i32;
}

/// Parse a `CF_HDROP` (`DROPFILES` + double-NUL list) buffer into `PathBuf`s.
///
/// Supports `fWide != 0` (UTF-16LE, lossless for unpaired surrogates and
/// paths longer than `MAX_PATH`). Returns an empty `Vec` for `fWide == 0`
/// (ANSI) or malformed/out-of-bounds headers.
pub fn parse_hdrop(buf: &[u8]) -> Vec<PathBuf> {
    parse_hdrop_checked(buf).unwrap_or_default()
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
    if get_data(data_obj, &fmt, &mut medium) < 0
        || medium.tymed != TYMED_HGLOBAL
        || medium.union_ptr.is_null()
    {
        return None;
    }
    let size = GlobalSize(medium.union_ptr);
    let ptr = GlobalLock(medium.union_ptr) as *const u8;
    let result = if !ptr.is_null() && size >= 4 {
        let buf = std::slice::from_raw_parts(ptr, size);
        let count = u32::from_le_bytes(buf[0..4].try_into().ok()?) as usize;
        if count == 0 || count > 4096 || 4usize.checked_add(count.checked_mul(4)?)? > buf.len() {
            None
        } else {
            let mut paths = Vec::with_capacity(count);
            for i in 0..count {
                let start = u32::from_le_bytes(buf[4 + i * 4..8 + i * 4].try_into().ok()?) as usize;
                let end = if i + 1 < count {
                    u32::from_le_bytes(buf[8 + i * 4..12 + i * 4].try_into().ok()?) as usize
                } else {
                    buf.len()
                };
                if start >= end || end > buf.len() {
                    return None;
                }
                let mut wide = vec![0u16; 32768];
                if SHGetPathFromIDListW(buf[start..].as_ptr() as Ptr, wide.as_mut_ptr()) != 0 {
                    let len = wide.iter().position(|u| *u == 0).unwrap_or(wide.len());
                    paths.push(PathBuf::from(OsString::from_wide(&wide[..len])));
                }
            }
            (!paths.is_empty()).then_some(paths)
        }
    } else {
        None
    };
    if !ptr.is_null() {
        GlobalUnlock(medium.union_ptr);
    }
    ReleaseStgMedium(&mut medium);
    result
}

fn parse_hdrop_checked(buf: &[u8]) -> Option<Vec<PathBuf>> {
    // DROPFILES: pFiles (u32), pt.x (i32), pt.y (i32), fNC (i32), fWide (i32) = 20 bytes.
    const HEADER_LEN: usize = 20;
    if buf.len() < HEADER_LEN {
        return None;
    }
    let p_files = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let f_wide = i32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
    if f_wide == 0
        || p_files < HEADER_LEN
        || p_files >= buf.len()
        || !(buf.len() - p_files).is_multiple_of(2)
    {
        return None;
    }

    let data = &buf[p_files..];
    let mut paths = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    let mut terminated = false;
    for pair in data.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            if current.is_empty() {
                terminated = true;
                break;
            }
            paths.push(PathBuf::from(OsString::from_wide(&current)));
            current.clear();
        } else {
            current.push(unit);
        }
    }
    if !terminated || paths.is_empty() {
        return None;
    }
    Some(paths)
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
        if let Some(paths) = shellidlist_paths(data_obj) {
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
    let ptr = GlobalLock(medium.union_ptr) as *const u8;
    let parsed = if !ptr.is_null() && size > 0 {
        let slice = std::slice::from_raw_parts(ptr, size);
        parse_hdrop_checked(slice)
    } else {
        None
    };
    if !ptr.is_null() {
        GlobalUnlock(medium.union_ptr);
    }
    ReleaseStgMedium(&mut medium);

    let Some(paths) = parsed else {
        if let Some(paths) = shellidlist_paths(data_obj) {
            let obj = &*(this as *const DropTargetObj);
            *obj.result.borrow_mut() = Some(Ok(paths));
            PostQuitMessage(0);
            return S_OK;
        }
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
        Some(Ok(paths)) => Ok(paths),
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

        // fWide = 0 (ANSI)
        let ansi = build_hdrop(20, 0, b"C:\\a.txt\0\0");
        assert!(parse_hdrop(&ansi).is_empty());

        // Missing trailing NUL after first entry
        let truncated: Vec<u8> = r"C:\a.txt"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let no_nul = build_hdrop(20, 1, &truncated);
        assert!(parse_hdrop(&no_nul).is_empty());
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
