//! In-proc COM `IShellExtInit` + `IContextMenu` shell extension for Zap.

#![cfg(windows)]

use std::cell::RefCell;
use std::ffi::{c_void, CStr, OsStr, OsString};
use std::mem::offset_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use crate::icon::{load_menu_bitmap, DeleteObject};
use crate::paths::selection::Rejection;
use crate::paths::win::extract_paths_from_data_object;
use crate::paths::write_invocation_file;
use crate::query::{Insert, Query};
use crate::settings::{MenuAction, ShellMenuConfig};

type Hresult = i32;
type Ptr = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

/// `{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F30}`
pub const CLSID_SHELL_EXT: Guid = Guid(
    0x9B4C_2E1A,
    0x7F3D,
    0x4A8B,
    [0xB6, 0x2E, 0x5C, 0x1D, 0x8E, 0x4A, 0x9F, 0x30],
);

const IID_IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ICLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ISHELL_EXT_INIT: Guid = Guid(0x0002_14E8, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ICONTEXT_MENU: Guid = Guid(0x0002_14E4, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

const S_OK: Hresult = 0;
const S_FALSE: Hresult = 1;
const E_FAIL: Hresult = 0x8000_4005_u32 as i32;
const E_NOINTERFACE: Hresult = 0x8000_4002_u32 as i32;
const E_POINTER: Hresult = 0x8000_4003_u32 as i32;
const E_INVALIDARG: Hresult = 0x8007_0057_u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: Hresult = 0x8004_0111_u32 as i32;
const CLASS_E_NOAGGREGATION: Hresult = 0x8004_0110_u32 as i32;

const MIIM_STATE: u32 = 0x0000_0001;
const MFS_DISABLED: u32 = 0x0000_0003;
const MIIM_ID: u32 = 0x0000_0002;
const MIIM_SUBMENU: u32 = 0x0000_0004;
const MIIM_STRING: u32 = 0x0000_0040;
const MIIM_BITMAP: u32 = 0x0000_0080;
const MIIM_FTYPE: u32 = 0x0000_0100;
const MFT_SEPARATOR: u32 = 0x0000_0800;

const CMIC_MASK_UNICODE: u32 = 0x0000_4000;

const GCS_VERBA: u32 = 0x0000;
const GCS_HELPTEXTA: u32 = 0x0001;
const GCS_VALIDATEA: u32 = 0x0002;
const GCS_VERBW: u32 = 0x0004;
const GCS_HELPTEXTW: u32 = 0x0005;
const GCS_VALIDATEW: u32 = 0x0006;

const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DLL_PROCESS_ATTACH: u32 = 1;

static DLL_MODULE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
struct MenuItemInfoW {
    cb_size: u32,
    f_mask: u32,
    f_type: u32,
    f_state: u32,
    w_id: u32,
    h_sub_menu: Ptr,
    hbmp_checked: Ptr,
    hbmp_unchecked: Ptr,
    dw_item_data: usize,
    dw_type_data: *mut u16,
    cch: u32,
    hbmp_item: Ptr,
}

#[repr(C)]
struct CmInvokeCommandInfo {
    cb_size: u32,
    f_mask: u32,
    hwnd: Ptr,
    lp_verb: *const i8,
    lp_parameters: *const i8,
    lp_directory: *const i8,
    n_show: i32,
    dw_hot_key: u32,
    h_icon: Ptr,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct CmInvokeCommandInfoEx {
    cb_size: u32,
    f_mask: u32,
    hwnd: Ptr,
    lp_verb: *const i8,
    lp_parameters: *const i8,
    lp_directory: *const i8,
    n_show: i32,
    dw_hot_key: u32,
    h_icon: Ptr,
    lp_title: *const i8,
    lp_verb_w: *const u16,
    lp_parameters_w: *const u16,
    lp_directory_w: *const u16,
    lp_title_w: *const u16,
    pt_invoke: Point,
}

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: Ptr,
    h_std_output: Ptr,
    h_std_error: Ptr,
}

#[repr(C)]
struct ProcessInformation {
    h_process: Ptr,
    h_thread: Ptr,
    dw_process_id: u32,
    dw_thread_id: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn DisableThreadLibraryCalls(h_lib_module: Ptr) -> i32;
    fn WideCharToMultiByte(
        codepage: u32,
        flags: u32,
        src: *const u16,
        len: i32,
        dst: *mut u8,
        cap: i32,
        default: *const u8,
        used_default: *mut i32,
    ) -> i32;
    fn GetModuleFileNameW(h_module: Ptr, lp_filename: *mut u16, n_size: u32) -> u32;
    fn CreateProcessW(
        lp_application_name: *const u16,
        lp_command_line: *mut u16,
        lp_process_attributes: Ptr,
        lp_thread_attributes: Ptr,
        b_inherit_handles: i32,
        dw_creation_flags: u32,
        lp_environment: Ptr,
        lp_current_directory: *const u16,
        lp_startup_info: *const StartupInfoW,
        lp_process_information: *mut ProcessInformation,
    ) -> i32;
    fn CloseHandle(h_object: Ptr) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn CreatePopupMenu() -> Ptr;
    fn DestroyMenu(h_menu: Ptr) -> i32;
    fn InsertMenuItemW(
        hmenu: Ptr,
        item: u32,
        f_by_position: i32,
        lpmi: *const MenuItemInfoW,
    ) -> i32;
    fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_z_path(p: &Path) -> Vec<u16> {
    p.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn resolve_bin_dir() -> Option<PathBuf> {
    let hmod = DLL_MODULE.load(Ordering::Acquire);
    let mut buf = vec![0u16; 32768];
    // SAFETY: `hmod` is null (executable) or our HMODULE; `buf` is writable.
    let len = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
    }
    let dll_path = PathBuf::from(OsString::from_wide(&buf[..len]));
    dll_path.parent().map(Path::to_path_buf)
}

fn append_win_arg(out: &mut Vec<u16>, arg: &OsStr) {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let units: Vec<u16> = arg.encode_wide().collect();
    if !units.is_empty() && !units.iter().any(|&u| matches!(u, 9 | 32 | QUOTE)) {
        out.extend(units);
        return;
    }
    out.push(QUOTE);
    let mut slashes = 0;
    for u in units {
        if u == SLASH {
            slashes += 1;
        } else {
            let count = if u == QUOTE { 2 * slashes + 1 } else { slashes };
            out.extend(std::iter::repeat_n(SLASH, count));
            out.push(u);
            slashes = 0;
        }
    }
    out.extend(std::iter::repeat_n(SLASH, 2 * slashes));
    out.push(QUOTE);
}

fn build_command_line(exe: &Path, args: &[&OsStr]) -> Vec<u16> {
    let mut cmd = Vec::new();
    append_win_arg(&mut cmd, exe.as_os_str());
    for arg in args {
        cmd.push(b' ' as u16);
        append_win_arg(&mut cmd, arg);
    }
    cmd.push(0);
    cmd
}

struct ExtState {
    paths: Vec<PathBuf>,
    oversized: bool,
    actions: Vec<MenuAction>,
    config: ShellMenuConfig,
    menu_bitmap: Ptr,
}

impl Default for ExtState {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            oversized: false,
            actions: Vec::new(),
            config: ShellMenuConfig::default(),
            menu_bitmap: std::ptr::null_mut(),
        }
    }
}

impl Drop for ExtState {
    fn drop(&mut self) {
        if !self.menu_bitmap.is_null() {
            // SAFETY: `menu_bitmap` was allocated by CreateDIBSection and is owned here.
            unsafe {
                DeleteObject(self.menu_bitmap);
            }
            self.menu_bitmap = std::ptr::null_mut();
        }
    }
}

#[repr(C)]
struct ShellExtInitVtbl {
    query_interface: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hresult,
    add_ref: unsafe extern "system" fn(Ptr) -> u32,
    release: unsafe extern "system" fn(Ptr) -> u32,
    initialize: unsafe extern "system" fn(Ptr, Ptr, Ptr, Ptr) -> Hresult,
}

#[repr(C)]
struct ContextMenuVtbl {
    query_interface: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hresult,
    add_ref: unsafe extern "system" fn(Ptr) -> u32,
    release: unsafe extern "system" fn(Ptr) -> u32,
    query_context_menu: unsafe extern "system" fn(Ptr, Ptr, u32, u32, u32, u32) -> Hresult,
    invoke_command: unsafe extern "system" fn(Ptr, *const CmInvokeCommandInfo) -> Hresult,
    get_command_string:
        unsafe extern "system" fn(Ptr, usize, u32, *const u32, *mut u8, u32) -> Hresult,
}

/// Multiple-interface COM object:
/// offset 0 holds `IShellExtInit` (canonical `IUnknown` identity) and
/// `context_menu_vtbl` holds `IContextMenu`.
#[repr(C)]
struct ZapShellExt {
    shell_ext_init_vtbl: *const ShellExtInitVtbl,
    context_menu_vtbl: *const ContextMenuVtbl,
    refs: AtomicU32,
    state: RefCell<ExtState>,
}

static SHELL_EXT_INIT_VTBL: ShellExtInitVtbl = ShellExtInitVtbl {
    query_interface: init_query_interface,
    add_ref: init_add_ref,
    release: init_release,
    initialize: init_initialize,
};

static CONTEXT_MENU_VTBL: ContextMenuVtbl = ContextMenuVtbl {
    query_interface: cm_query_interface,
    add_ref: cm_add_ref,
    release: cm_release,
    query_context_menu: cm_query_context_menu,
    invoke_command: cm_invoke_command,
    get_command_string: cm_get_command_string,
};

impl Drop for ZapShellExt {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl ZapShellExt {
    fn new_com() -> *mut Self {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::new(Self {
            shell_ext_init_vtbl: &SHELL_EXT_INIT_VTBL,
            context_menu_vtbl: &CONTEXT_MENU_VTBL,
            refs: AtomicU32::new(1),
            state: RefCell::new(ExtState::default()),
        });
        Box::into_raw(obj)
    }

    unsafe fn base_from_context_menu(this: Ptr) -> *mut Self {
        (this as *mut u8).sub(offset_of!(ZapShellExt, context_menu_vtbl)) as *mut Self
    }
}

unsafe fn query_interface_base(
    base: *mut ZapShellExt,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    if base.is_null() || riid.is_null() {
        *ppv = std::ptr::null_mut();
        return E_NOINTERFACE;
    }
    let iid = &*riid;
    if *iid == IID_IUNKNOWN || *iid == IID_ISHELL_EXT_INIT {
        // COM identity rule: IUnknown always returns the canonical offset-0 pointer.
        *ppv = base as Ptr;
        (*base).refs.fetch_add(1, Ordering::Relaxed);
        S_OK
    } else if *iid == IID_ICONTEXT_MENU {
        *ppv = &mut (*base).context_menu_vtbl as *mut _ as Ptr;
        (*base).refs.fetch_add(1, Ordering::Relaxed);
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe fn add_ref_base(base: *mut ZapShellExt) -> u32 {
    if base.is_null() {
        return 0;
    }
    (*base).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn release_base(base: *mut ZapShellExt) -> u32 {
    if base.is_null() {
        return 0;
    }
    let left = (*base).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(base));
    }
    left
}

unsafe extern "system" fn init_query_interface(
    this: Ptr,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        query_interface_base(this as *mut ZapShellExt, riid, ppv)
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn init_add_ref(this: Ptr) -> u32 {
    catch_unwind(AssertUnwindSafe(|| add_ref_base(this as *mut ZapShellExt))).unwrap_or(0)
}

unsafe extern "system" fn init_release(this: Ptr) -> u32 {
    catch_unwind(AssertUnwindSafe(|| release_base(this as *mut ZapShellExt))).unwrap_or(0)
}

unsafe extern "system" fn init_initialize(
    this: Ptr,
    _pidl_folder: Ptr,
    data_obj: Ptr,
    _hkey_prog_id: Ptr,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return E_POINTER;
        }
        let ext = &*(this as *const ZapShellExt);
        // Invalidate the old selection before calling back into IDataObject.
        {
            let mut state = ext.state.borrow_mut();
            state.paths.clear();
            state.actions.clear();
            state.oversized = false;
        }
        let extracted = extract_paths_from_data_object(data_obj);
        // Invalidate any nested query made by the IDataObject as well.
        let mut state = ext.state.borrow_mut();
        state.paths.clear();
        state.actions.clear();
        state.oversized = matches!(extracted, Err(Rejection::TooLarge));
        match extracted {
            Ok(paths) => {
                state.paths = paths;
                S_OK
            }
            Err(Rejection::TooLarge) => S_OK, // disabled explanation only
            Err(Rejection::Invalid) => E_INVALIDARG,
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn cm_query_interface(
    this: Ptr,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return if ppv.is_null() {
                E_POINTER
            } else {
                *ppv = std::ptr::null_mut();
                E_NOINTERFACE
            };
        }
        query_interface_base(ZapShellExt::base_from_context_menu(this), riid, ppv)
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn cm_add_ref(this: Ptr) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        add_ref_base(ZapShellExt::base_from_context_menu(this))
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn cm_release(this: Ptr) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        release_base(ZapShellExt::base_from_context_menu(this))
    }))
    .unwrap_or(0)
}

unsafe fn insert_string_item(
    hmenu: Ptr,
    pos: u32,
    id: u32,
    text: &str,
    hbmp: Ptr,
    submenu: Ptr,
    disabled: bool,
) -> bool {
    let mut text_w = wide_z(text);
    let mut f_mask = MIIM_ID | MIIM_STRING;
    if disabled {
        f_mask |= MIIM_STATE;
    }
    if !hbmp.is_null() {
        f_mask |= MIIM_BITMAP;
    }
    if !submenu.is_null() {
        f_mask |= MIIM_SUBMENU;
    }
    let mii = MenuItemInfoW {
        cb_size: std::mem::size_of::<MenuItemInfoW>() as u32,
        f_mask,
        f_type: 0,
        f_state: if disabled { MFS_DISABLED } else { 0 },
        w_id: id,
        h_sub_menu: submenu,
        hbmp_checked: std::ptr::null_mut(),
        hbmp_unchecked: std::ptr::null_mut(),
        dw_item_data: 0,
        dw_type_data: text_w.as_mut_ptr(),
        cch: 0,
        hbmp_item: hbmp,
    };
    InsertMenuItemW(hmenu, pos, 1, &mii) != 0
}

unsafe fn insert_separator_item(hmenu: Ptr, pos: u32) -> bool {
    let mii = MenuItemInfoW {
        cb_size: std::mem::size_of::<MenuItemInfoW>() as u32,
        f_mask: MIIM_FTYPE,
        f_type: MFT_SEPARATOR,
        f_state: 0,
        w_id: 0,
        h_sub_menu: std::ptr::null_mut(),
        hbmp_checked: std::ptr::null_mut(),
        hbmp_unchecked: std::ptr::null_mut(),
        dw_item_data: 0,
        dw_type_data: std::ptr::null_mut(),
        cch: 0,
        hbmp_item: std::ptr::null_mut(),
    };
    InsertMenuItemW(hmenu, pos, 1, &mii) != 0
}

unsafe extern "system" fn cm_query_context_menu(
    this: Ptr,
    hmenu: Ptr,
    index_menu: u32,
    id_cmd_first: u32,
    id_cmd_last: u32,
    u_flags: u32,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return E_INVALIDARG;
        }
        if hmenu.is_null() {
            let ext = &*ZapShellExt::base_from_context_menu(this);
            ext.state.borrow_mut().actions.clear();
            return E_INVALIDARG;
        }
        query_menu(
            this,
            hmenu,
            index_menu,
            id_cmd_first,
            id_cmd_last,
            u_flags,
            ShellMenuConfig::load(),
        )
    }))
    .unwrap_or(E_FAIL)
}

unsafe fn query_menu(
    this: Ptr,
    hmenu: Ptr,
    index_menu: u32,
    id_cmd_first: u32,
    id_cmd_last: u32,
    u_flags: u32,
    cfg: ShellMenuConfig,
) -> Hresult {
    let ext = &*ZapShellExt::base_from_context_menu(this);
    let mut state = ext.state.borrow_mut();
    let query = Query {
        index: index_menu,
        first: id_cmd_first,
        last: id_cmd_last,
        flags: u_flags,
        has_selection: !state.paths.is_empty(),
    };
    if state.oversized {
        return query.explain_limit(&cfg, &mut state.actions, |pos, id, label| {
            insert_string_item(
                hmenu,
                pos,
                id,
                label,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                true,
            )
        }) as Hresult;
    }
    let mut submenu = std::ptr::null_mut::<c_void>();
    let ExtState {
        actions,
        menu_bitmap,
        ..
    } = &mut *state;
    let used = query.populate(&cfg, actions, |step| match step {
        Insert::Begin { grouped } => {
            // Keep a loaded bitmap alive while this handler exists. Explorer
            // may ask again before releasing the previous menu.
            if cfg.icons && menu_bitmap.is_null() {
                if let Some(dir) = resolve_bin_dir() {
                    *menu_bitmap = load_menu_bitmap(&dir);
                }
            }
            if grouped {
                submenu = CreatePopupMenu();
                !submenu.is_null()
            } else {
                true
            }
        }
        Insert::Separator { pos } => insert_separator_item(submenu, pos),
        Insert::Item { pos, id, action } => insert_string_item(
            if submenu.is_null() { hmenu } else { submenu },
            pos,
            id,
            action.label(cfg.language, cfg.layout),
            if cfg.icons {
                *menu_bitmap
            } else {
                std::ptr::null_mut()
            },
            std::ptr::null_mut(),
            false,
        ),
        Insert::Attach { pos, id } => insert_string_item(
            hmenu,
            pos,
            id,
            "Zap",
            if cfg.icons {
                *menu_bitmap
            } else {
                std::ptr::null_mut()
            },
            submenu,
            false,
        ),
    });
    if used == 0 && !submenu.is_null() {
        DestroyMenu(submenu);
    }
    state.config = cfg;
    used as Hresult
}

unsafe fn copy_ansi_str(src: &str, dst: *mut u8, cch_max: u32) -> Hresult {
    if dst.is_null() || cch_max == 0 {
        return E_INVALIDARG;
    }
    let bytes = src.as_bytes();
    let max_copy = (cch_max as usize - 1).min(bytes.len());
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, max_copy);
    *dst.add(max_copy) = 0;
    S_OK
}

/// ANSI hosts need CP_ACP, not Rust's UTF-8. If the active code page cannot
/// represent the translated hint, prefer legible ASCII over substitution marks.
/// The canonical verbs themselves are ASCII in all languages.
unsafe fn copy_ansi_help(
    action: MenuAction,
    language: crate::settings::Language,
    dst: *mut u8,
    cch_max: u32,
) -> Hresult {
    let src = action.help_text(language);
    if dst.is_null() || cch_max == 0 {
        return E_INVALIDARG;
    }
    if src.is_ascii() {
        return copy_ansi_str(src, dst, cch_max);
    }
    let wide: Vec<u16> = src.encode_utf16().collect();
    let mut bytes = vec![0u8; wide.len() * 4];
    // SAFETY: static help text is short; slices and lengths describe the exact
    // initialized source and destination regions. NULL defaults allow UTF-8 ACP.
    let len = WideCharToMultiByte(
        0,
        0,
        wide.as_ptr(),
        wide.len() as i32,
        bytes.as_mut_ptr(),
        bytes.len() as i32,
        std::ptr::null(),
        std::ptr::null_mut(),
    );
    if len > 0 && (len as u32) < cch_max && !bytes[..len as usize].contains(&b'?') {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, len as usize);
        *dst.add(len as usize) = 0;
        S_OK
    } else {
        copy_ansi_str(
            action.help_text(crate::settings::Language::English),
            dst,
            cch_max,
        )
    }
}

unsafe fn copy_wide_str(src: &str, dst: *mut u16, cch_max: u32) -> Hresult {
    if dst.is_null() || cch_max == 0 {
        return E_INVALIDARG;
    }
    let units: Vec<u16> = src.encode_utf16().collect();
    let max_copy = (cch_max as usize - 1).min(units.len());
    std::ptr::copy_nonoverlapping(units.as_ptr(), dst, max_copy);
    *dst.add(max_copy) = 0;
    S_OK
}

unsafe extern "system" fn cm_get_command_string(
    this: Ptr,
    id_cmd: usize,
    u_type: u32,
    _p_reserved: *const u32,
    psz_name: *mut u8,
    cch_max: u32,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return E_INVALIDARG;
        }
        let ext = &*ZapShellExt::base_from_context_menu(this);
        let state = ext.state.borrow();
        let Some(&action) = state.actions.get(id_cmd) else {
            return E_INVALIDARG;
        };
        match u_type {
            GCS_VALIDATEA | GCS_VALIDATEW => S_OK,
            GCS_VERBA => copy_ansi_str(action.canonical_verb(), psz_name, cch_max),
            GCS_VERBW => copy_wide_str(action.canonical_verb(), psz_name as *mut u16, cch_max),
            GCS_HELPTEXTA => copy_ansi_help(action, state.config.language, psz_name, cch_max),
            GCS_HELPTEXTW => copy_wide_str(
                action.help_text(state.config.language),
                psz_name as *mut u16,
                cch_max,
            ),
            _ => E_INVALIDARG,
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe fn wide_ptr_to_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while len < 1024 && *ptr.add(len) != 0 {
        len += 1;
    }
    Some(String::from_utf16_lossy(std::slice::from_raw_parts(
        ptr, len,
    )))
}

unsafe fn resolve_action(
    actions: &[MenuAction],
    pici: *const CmInvokeCommandInfo,
) -> Option<MenuAction> {
    let info = &*pici;
    let is_ex = (info.f_mask & CMIC_MASK_UNICODE) != 0
        && info.cb_size as usize >= std::mem::size_of::<CmInvokeCommandInfoEx>();

    if is_ex {
        let ex = &*(pici as *const CmInvokeCommandInfoEx);
        let raw_w = ex.lp_verb_w as usize;
        if raw_w != 0 {
            if (raw_w >> 16) == 0 {
                return actions.get(raw_w).copied();
            }
            // If the host supplied a Unicode verb, reject unknown/disabled
            // names rather than falling through to ANSI (where NULL is offset 0).
            let verb = wide_ptr_to_string(ex.lp_verb_w)?;
            let action = MenuAction::from_verb(&verb)?;
            return actions.contains(&action).then_some(action);
        }
    }

    let raw = info.lp_verb as usize;
    if (raw >> 16) == 0 {
        return actions.get(raw).copied();
    }
    if let Ok(verb) = CStr::from_ptr(info.lp_verb).to_str() {
        if let Some(action) = MenuAction::from_verb(verb) {
            return actions.contains(&action).then_some(action);
        }
    }
    None
}

unsafe extern "system" fn cm_invoke_command(
    this: Ptr,
    pici: *const CmInvokeCommandInfo,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() || pici.is_null() {
            return E_INVALIDARG;
        }
        let info = &*pici;
        if (info.cb_size as usize) < std::mem::size_of::<CmInvokeCommandInfo>() {
            return E_INVALIDARG;
        }
        let ext = &*ZapShellExt::base_from_context_menu(this);
        let state = ext.state.borrow();
        let Some(action) = resolve_action(&state.actions, pici) else {
            return E_INVALIDARG;
        };
        if state.paths.is_empty() {
            return E_FAIL;
        }
        let Some(bin_dir) = resolve_bin_dir() else {
            return E_FAIL;
        };
        let Ok(handoff_file) = write_invocation_file(&state.paths) else {
            return E_FAIL;
        };
        let launch = action.launch();
        let exe_path = bin_dir.join(launch.executable);
        let mut args: Vec<&OsStr> = launch.args.iter().map(OsStr::new).collect();
        args.push(handoff_file.as_os_str());
        let mut cmd_line = build_command_line(&exe_path, &args);
        let flags = CREATE_NEW_PROCESS_GROUP
            | if launch.windowless {
                CREATE_NO_WINDOW
            } else {
                0
            };

        let app_w = wide_z_path(&exe_path);
        let si = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as u32,
            lp_reserved: std::ptr::null_mut(),
            lp_desktop: std::ptr::null_mut(),
            lp_title: std::ptr::null_mut(),
            dw_x: 0,
            dw_y: 0,
            dw_x_size: 0,
            dw_y_size: 0,
            dw_x_count_chars: 0,
            dw_y_count_chars: 0,
            dw_fill_attribute: 0,
            dw_flags: 0,
            w_show_window: 0,
            cb_reserved2: 0,
            lp_reserved2: std::ptr::null_mut(),
            h_std_input: std::ptr::null_mut(),
            h_std_output: std::ptr::null_mut(),
            h_std_error: std::ptr::null_mut(),
        };
        let mut pi = ProcessInformation {
            h_process: std::ptr::null_mut(),
            h_thread: std::ptr::null_mut(),
            dw_process_id: 0,
            dw_thread_id: 0,
        };

        let ok = CreateProcessW(
            app_w.as_ptr(),
            cmd_line.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            flags,
            std::ptr::null_mut(),
            std::ptr::null(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            let _ = std::fs::remove_file(&handoff_file);
            return E_FAIL;
        }
        if action == MenuAction::Dialog && pi.dw_process_id != 0 {
            let _ = AllowSetForegroundWindow(pi.dw_process_id);
        }
        if !pi.h_thread.is_null() {
            CloseHandle(pi.h_thread);
        }
        if !pi.h_process.is_null() {
            CloseHandle(pi.h_process);
        }
        S_OK
    }))
    .unwrap_or(E_FAIL)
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
}

static CLASS_FACTORY_VTBL: ClassFactoryVtbl = ClassFactoryVtbl {
    query_interface: cf_query_interface,
    add_ref: cf_add_ref,
    release: cf_release,
    create_instance: cf_create_instance,
    lock_server: cf_lock_server,
};

impl Drop for ClassFactoryObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl ClassFactoryObj {
    fn new_com() -> *mut Self {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::new(Self {
            vtbl: &CLASS_FACTORY_VTBL,
            refs: AtomicU32::new(1),
        });
        Box::into_raw(obj)
    }
}

unsafe extern "system" fn cf_query_interface(
    this: Ptr,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        if this.is_null() || riid.is_null() {
            *ppv = std::ptr::null_mut();
            return E_NOINTERFACE;
        }
        let iid = &*riid;
        if *iid == IID_IUNKNOWN || *iid == IID_ICLASS_FACTORY {
            *ppv = this;
            (*(this as *const ClassFactoryObj))
                .refs
                .fetch_add(1, Ordering::Relaxed);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn cf_add_ref(this: Ptr) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        (*(this as *const ClassFactoryObj))
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn cf_release(this: Ptr) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        let left = (*(this as *const ClassFactoryObj))
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1;
        if left == 0 {
            drop(Box::from_raw(this as *mut ClassFactoryObj));
        }
        left
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn cf_create_instance(
    _this: Ptr,
    outer: Ptr,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = std::ptr::null_mut();
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        let ext = ZapShellExt::new_com();
        let hr = query_interface_base(ext, riid, ppv);
        release_base(ext);
        hr
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn cf_lock_server(_this: Ptr, lock: i32) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if lock != 0 {
            SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
        } else {
            let mut cur = SERVER_LOCKS.load(Ordering::Acquire);
            while cur > 0 {
                match SERVER_LOCKS.compare_exchange_weak(
                    cur,
                    cur - 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(next) => cur = next,
                }
            }
        }
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

/// DLL entry point invoked by Windows loader on load/unload.
///
/// # Safety
/// `hinst` must be a valid module handle supplied by Windows when `reason == DLL_PROCESS_ATTACH`.
#[no_mangle]
pub unsafe extern "system" fn DllMain(hinst: Ptr, reason: u32, _reserved: Ptr) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        DLL_MODULE.store(hinst, Ordering::Release);
        let _ = DisableThreadLibraryCalls(hinst);
    }
    1
}

/// Standard COM class factory export.
///
/// # Safety
/// `rclsid`, `riid`, and `ppv` must point to valid memory owned by the caller.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut Ptr,
) -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = std::ptr::null_mut();
        if rclsid.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        let clsid = *rclsid;
        let cmd_guid = crate::explorer_command::CommandGuid(clsid.0, clsid.1, clsid.2, clsid.3);
        if cmd_guid == crate::explorer_command::CLSID_EXPLORER_COMMAND {
            return crate::explorer_command::get_class_object(rclsid, riid, ppv);
        }
        if clsid != CLSID_SHELL_EXT {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory = ClassFactoryObj::new_com() as Ptr;
        let hr = cf_query_interface(factory, riid, ppv);
        cf_release(factory);
        hr
    }))
    .unwrap_or(E_FAIL)
}

/// Standard COM unload check export.
///
/// # Safety
/// Safe to invoke from COM runtime threads with no extra pointer requirements.
#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> Hresult {
    catch_unwind(AssertUnwindSafe(|| {
        if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0
            && SERVER_LOCKS.load(Ordering::Acquire) == 0
            && crate::explorer_command::can_unload_now()
        {
            S_OK
        } else {
            S_FALSE
        }
    }))
    .unwrap_or(S_FALSE)
}

// Serialize native tests that inspect the DLL-wide COM lifetime counters.
#[cfg(test)]
pub(crate) static NATIVE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod menu_tests {
    use super::*;
    use crate::settings::{Language, MenuLayout};
    use std::ptr::null_mut;
    #[link(name = "user32")]
    extern "system" {
        fn GetMenuItemCount(menu: Ptr) -> i32;
        fn GetMenuItemID(menu: Ptr, pos: i32) -> u32;
        fn GetSubMenu(menu: Ptr, pos: i32) -> Ptr;
        fn GetMenuStringW(menu: Ptr, item: u32, text: *mut u16, len: i32, flags: u32) -> i32;
    }

    #[test]
    fn hmenu_hierarchy_localized_flags_and_safe_click_resolution() {
        // Local popup handles only; no registry, real menu or process launch.
        let _guard = NATIVE_TEST_LOCK.lock().unwrap();
        unsafe {
            let base = ZapShellExt::new_com();
            let this = &mut (*base).context_menu_vtbl as *mut _ as Ptr;
            (*base).state.borrow_mut().paths = vec![PathBuf::from(r"C:\Fixture\Example.txt"); 150];
            let expected_actions = [
                MenuAction::Dialog,
                MenuAction::Recycle,
                MenuAction::QuickDelete,
            ];
            for lang in [Language::English, Language::Russian] {
                for layout in [MenuLayout::Submenu, MenuLayout::Flat] {
                    for mask in 0..8 {
                        let cfg = ShellMenuConfig {
                            language: lang,
                            layout,
                            icons: false,
                            show_dialog: mask & 1 != 0,
                            show_recycle: mask & 2 != 0,
                            show_quick_delete: mask & 4 != 0,
                            shift_only: true,
                            ..ShellMenuConfig::default()
                        };
                        let shown: Vec<_> = expected_actions
                            .iter()
                            .enumerate()
                            .filter_map(|(i, action)| (mask & (1 << i) != 0).then_some(*action))
                            .collect();
                        let parent = !shown.is_empty() && layout == MenuLayout::Submenu;
                        let ids = shown.len() + usize::from(parent);
                        let menu = CreatePopupMenu();
                        assert!(!menu.is_null());
                        assert_eq!(
                            query_menu(this, menu, 0, 100, 130, 0x100, cfg.clone()),
                            ids as i32
                        );
                        assert_eq!(GetMenuItemCount(menu), if parent { 1 } else { ids as i32 });
                        let actual = if parent { GetSubMenu(menu, 0) } else { menu };
                        assert!(!actual.is_null());
                        let separator =
                            parent && shown.len() > 1 && shown.contains(&MenuAction::QuickDelete);
                        assert_eq!(
                            GetMenuItemCount(actual),
                            (shown.len() + usize::from(separator)) as i32
                        );
                        assert_eq!((*base).state.borrow().actions, shown);
                        for (idx, &action) in shown.iter().enumerate() {
                            let pos =
                                idx + usize::from(separator && action == MenuAction::QuickDelete);
                            assert_eq!(GetMenuItemID(actual, pos as i32), 100 + idx as u32);
                            let mut label = [0u16; 128];
                            let len = GetMenuStringW(
                                actual,
                                pos as u32,
                                label.as_mut_ptr(),
                                label.len() as i32,
                                0x400,
                            );
                            assert_eq!(
                                String::from_utf16(&label[..len as usize]).unwrap(),
                                action.label(lang, layout)
                            );
                            let mut info: CmInvokeCommandInfoEx = std::mem::zeroed();
                            info.cb_size = std::mem::size_of_val(&info) as u32;
                            let pointer = |p: &CmInvokeCommandInfoEx| {
                                p as *const _ as *const CmInvokeCommandInfo
                            };
                            info.lp_verb = idx as *const i8; // offset 0 is a null pointer by contract
                            assert_eq!(
                                resolve_action(&(*base).state.borrow().actions, pointer(&info)),
                                Some(action)
                            );
                            let ansi = std::ffi::CString::new(action.canonical_verb()).unwrap();
                            info.lp_verb = ansi.as_ptr();
                            assert_eq!(
                                resolve_action(&(*base).state.borrow().actions, pointer(&info)),
                                Some(action)
                            );
                            let wide = wide_z(action.canonical_verb());
                            info.lp_verb = std::ptr::null();
                            info.f_mask = CMIC_MASK_UNICODE;
                            info.lp_verb_w = wide.as_ptr();
                            assert_eq!(
                                resolve_action(&(*base).state.borrow().actions, pointer(&info)),
                                Some(action)
                            );
                            let unknown = wide_z("unknown_verb");
                            info.lp_verb_w = unknown.as_ptr();
                            assert_eq!(
                                resolve_action(&(*base).state.borrow().actions, pointer(&info)),
                                None
                            );
                        }
                        assert!(DestroyMenu(menu) != 0);
                        let hidden = CreatePopupMenu();
                        assert_eq!(query_menu(this, hidden, 0, 100, 130, 0, cfg), 0);
                        assert_eq!(GetMenuItemCount(hidden), 0);
                        let mut b = [0; 32];
                        assert_eq!(
                            cm_get_command_string(
                                this,
                                0,
                                GCS_VERBA,
                                std::ptr::null(),
                                b.as_mut_ptr(),
                                32
                            ),
                            E_INVALIDARG
                        );
                        assert!(DestroyMenu(hidden) != 0);
                    }
                }
            }
            assert_eq!(
                init_initialize(base as Ptr, null_mut(), null_mut(), null_mut()),
                S_OK
            );
            assert!((*base).state.borrow().paths.is_empty());
            assert_eq!(release_base(base), 0);
        }
    }

    #[test]
    fn help_buffers_respect_caps_and_command_visibility() {
        let _guard = NATIVE_TEST_LOCK.lock().unwrap();
        unsafe {
            let base = ZapShellExt::new_com();
            let this = &mut (*base).context_menu_vtbl as *mut _ as Ptr;
            (*base).state.borrow_mut().config.language = Language::Russian;
            (*base).state.borrow_mut().actions = vec![MenuAction::QuickDelete];
            let mut ansi = [0xFFu8; 128];
            let mut wide = [0xFFFFu16; 128];
            let ask = |index, kind, ptr, n| {
                cm_get_command_string(this, index, kind, std::ptr::null(), ptr, n)
            };
            assert_eq!(ask(0, GCS_HELPTEXTA, ansi.as_mut_ptr(), 0), E_INVALIDARG);
            assert_eq!(ask(0, GCS_HELPTEXTA, ansi.as_mut_ptr(), 1), S_OK);
            assert_eq!(&ansi[..2], &[0, 0xff]);
            assert_eq!(ask(0, GCS_HELPTEXTA, ansi.as_mut_ptr(), 127), S_OK);
            let n = ansi.iter().position(|&c| c == 0).unwrap();
            assert!(n > 0 && n < 127 && !ansi[..n].contains(&b'?'));
            assert_eq!(ansi[127], 0xff);
            assert_eq!(ask(0, GCS_HELPTEXTW, wide.as_mut_ptr().cast(), 127), S_OK);
            let n = wide.iter().position(|&c| c == 0).unwrap();
            assert_eq!(
                String::from_utf16(&wide[..n]).unwrap(),
                MenuAction::QuickDelete.help_text(Language::Russian)
            );
            assert_eq!(wide[127], 0xffff);
            assert_eq!(ask(0, GCS_VALIDATEA, null_mut(), 0), S_OK);
            assert_eq!(ask(1, GCS_VALIDATEW, null_mut(), 0), E_INVALIDARG);
            assert_eq!(
                cm_query_context_menu(this, null_mut(), 0, 1, 5, 0),
                E_INVALIDARG
            );
            assert_eq!(ask(0, GCS_VALIDATEA, null_mut(), 0), E_INVALIDARG);
            assert_eq!(release_base(base), 0);
        }
    }

    #[test]
    fn zapw_command_line_preserves_handoff_utf16() {
        use std::ffi::OsString;
        let exe = Path::new(r"C:\Zap Test\zapw.exe");
        let mut path: Vec<u16> = r"C:\long path\я".encode_utf16().collect();
        path.push(0xD800);
        path.push(b'\\' as u16);
        let path = OsString::from_wide(&path);
        let actual = build_command_line(exe, &[OsStr::new("--consume-paths-file"), &path]);
        let mut expected: Vec<u16> =
            r#""C:\Zap Test\zapw.exe" --consume-paths-file "C:\long path\я"#
                .encode_utf16()
                .collect();
        expected.extend([0xD800, b'\\' as u16, b'\\' as u16, b'"' as u16, 0]);
        assert_eq!(actual, expected);
    }
}
