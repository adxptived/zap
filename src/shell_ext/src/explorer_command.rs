//! Windows 11 top-level `IExplorerCommand` + `IEnumExplorerCommand` COM handler.
//!
//! Reuses `crate::settings`, `crate::paths`, and `crate::paths::selection` so
//! Windows 11's modern context menu shares the exact localized titles, icon
//! policy, Shift-only visibility, selection budget, and lossless handoff to
//! `zapg.exe` / `zapw.exe` while classic `IContextMenu` remains intact for
//! Windows 10, portable builds, and alternative file managers.

use std::path::Path;

use crate::settings::{Language, MenuAction, MenuLayout, ShellMenuConfig};

/// Raw COM GUID layout (`repr(C)`), usable in both cross-platform contracts and
/// Windows COM FFI.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CommandGuid(pub u32, pub u16, pub u16, pub [u8; 8]);

/// CLSID for Zap's Windows 11 top-level `IExplorerCommand` root handler:
/// `{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F31}`
pub const CLSID_EXPLORER_COMMAND: CommandGuid = CommandGuid(
    0x9B4C_2E1A,
    0x7F3D,
    0x4A8B,
    [0xB6, 0x2E, 0x5C, 0x1D, 0x8E, 0x4A, 0x9F, 0x31],
);

/// Registry / sparse-MSIX string form of [`CLSID_EXPLORER_COMMAND`].
pub const CLSID_EXPLORER_COMMAND_STR: &str = "{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F31}";

/// Canonical command GUIDs returned by `IExplorerCommand::GetCanonicalName`.
pub const CANONICAL_GUID_ROOT: CommandGuid = CLSID_EXPLORER_COMMAND;
pub const CANONICAL_GUID_DIALOG: CommandGuid = CommandGuid(
    0x9B4C_2E1A,
    0x7F3D,
    0x4A8B,
    [0xB6, 0x2E, 0x5C, 0x1D, 0x8E, 0x4A, 0x9F, 0x32],
);
pub const CANONICAL_GUID_RECYCLE: CommandGuid = CommandGuid(
    0x9B4C_2E1A,
    0x7F3D,
    0x4A8B,
    [0xB6, 0x2E, 0x5C, 0x1D, 0x8E, 0x4A, 0x9F, 0x33],
);
pub const CANONICAL_GUID_QUICK_DELETE: CommandGuid = CommandGuid(
    0x9B4C_2E1A,
    0x7F3D,
    0x4A8B,
    [0xB6, 0x2E, 0x5C, 0x1D, 0x8E, 0x4A, 0x9F, 0x34],
);
pub const CANONICAL_GUID_SEPARATOR: CommandGuid = CommandGuid(
    0x9B4C_2E1A,
    0x7F3D,
    0x4A8B,
    [0xB6, 0x2E, 0x5C, 0x1D, 0x8E, 0x4A, 0x9F, 0x35],
);

/// `EXPCMDSTATE` constants from `ShObjIdl_core.h`.
pub const ECS_ENABLED: u32 = 0x0000_0000;
pub const ECS_DISABLED: u32 = 0x0000_0001;
pub const ECS_HIDDEN: u32 = 0x0000_0002;

/// `EXPCMDFLAGS` constants from `ShObjIdl_core.h`.
pub const ECF_DEFAULT: u32 = 0x0000_0000;
pub const ECF_HASSUBCOMMANDS: u32 = 0x0000_0001;
pub const ECF_ISSEPARATOR: u32 = 0x0000_0020;

/// Node kind in the Windows 11 `IExplorerCommand` tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Root,
    Action(MenuAction),
    Separator,
}

/// Summary of the current Explorer selection passed to `GetState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionState {
    Empty,
    Valid,
    TooLarge,
}

impl CommandKind {
    /// Localized display title for `IExplorerCommand::GetTitle`.
    pub fn title(self, cfg: &ShellMenuConfig) -> Option<&'static str> {
        match self {
            Self::Root => Some("Zap"),
            Self::Action(action) => Some(action.label(cfg.language, MenuLayout::Submenu)),
            Self::Separator => None,
        }
    }

    /// Localized tooltip for `IExplorerCommand::GetToolTip`.
    pub fn tooltip(self, cfg: &ShellMenuConfig) -> Option<&'static str> {
        match self {
            Self::Root => Some(match cfg.language.resolve() {
                Language::Russian => "Удаление файлов и папок через Zap",
                _ => "Fast file and folder deletion with Zap",
            }),
            Self::Action(action) => Some(action.help_text(cfg.language)),
            Self::Separator => None,
        }
    }

    /// Stable canonical GUID for `IExplorerCommand::GetCanonicalName`.
    pub fn canonical_guid(self) -> CommandGuid {
        match self {
            Self::Root => CANONICAL_GUID_ROOT,
            Self::Action(MenuAction::Dialog) => CANONICAL_GUID_DIALOG,
            Self::Action(MenuAction::Recycle) => CANONICAL_GUID_RECYCLE,
            Self::Action(MenuAction::QuickDelete) => CANONICAL_GUID_QUICK_DELETE,
            Self::Separator => CANONICAL_GUID_SEPARATOR,
        }
    }

    /// `EXPCMDFLAGS` returned by `IExplorerCommand::GetFlags`.
    pub fn flags(self) -> u32 {
        match self {
            Self::Root => ECF_HASSUBCOMMANDS,
            Self::Action(_) => ECF_DEFAULT,
            Self::Separator => ECF_ISSEPARATOR,
        }
    }

    /// Compute `EXPCMDSTATE` honoring `menu.enabled`, `menu.shift_only`,
    /// action toggles, and selection budget.
    pub fn state(self, cfg: &ShellMenuConfig, selection: SelectionState, shift_held: bool) -> u32 {
        if !cfg.enabled || (cfg.shift_only && !shift_held) || subcommands_for(cfg).is_empty() {
            return ECS_HIDDEN;
        }
        match selection {
            SelectionState::Empty => ECS_HIDDEN,
            SelectionState::TooLarge => match self {
                Self::Separator => ECS_HIDDEN,
                Self::Root | Self::Action(_) => ECS_DISABLED,
            },
            SelectionState::Valid => ECS_ENABLED,
        }
    }
}

/// Build the ordered subcommand list for the Windows 11 top-level "Zap" root.
pub fn subcommands_for(cfg: &ShellMenuConfig) -> Vec<CommandKind> {
    let mut submenu_cfg = cfg.clone();
    submenu_cfg.layout = MenuLayout::Submenu;
    let built = submenu_cfg.build_actions();
    let mut out = Vec::with_capacity(built.len() + 1);
    for (action, sep_before) in built {
        if sep_before {
            out.push(CommandKind::Separator);
        }
        out.push(CommandKind::Action(action));
    }
    out
}

/// Native Windows shell icon resources matching `zap::context_menu`.
const ICON_RECYCLE: &str = r"%SystemRoot%\System32\imageres.dll,-55";
const ICON_PERMANENT_DELETE: &str = r"%SystemRoot%\System32\imageres.dll,-89";

/// Resolve the icon resource string for `IExplorerCommand::GetIcon`.
///
/// Prefers `zap.ico` in `bin_dir` if present, otherwise falls back to
/// `zapg.exe,0`. Returns `None` when icons are disabled in settings.
pub fn icon_spec(cfg: &ShellMenuConfig, bin_dir: &Path) -> Option<String> {
    if !cfg.icons {
        return None;
    }
    let ico = bin_dir.join("zap.ico");
    if ico.is_file() {
        Some(ico.to_string_lossy().into_owned())
    } else {
        Some(format!("{},0", bin_dir.join("zapg.exe").display()))
    }
}

/// Resolve an action-specific icon resource string for `IExplorerCommand::GetIcon`.
pub fn icon_spec_for(kind: CommandKind, cfg: &ShellMenuConfig, bin_dir: &Path) -> Option<String> {
    if !cfg.icons {
        return None;
    }
    match kind {
        CommandKind::Separator => None,
        CommandKind::Action(MenuAction::Recycle) => Some(ICON_RECYCLE.to_owned()),
        CommandKind::Action(MenuAction::QuickDelete) => Some(ICON_PERMANENT_DELETE.to_owned()),
        CommandKind::Root | CommandKind::Action(MenuAction::Dialog) => icon_spec(cfg, bin_dir),
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::cell::Cell;
    use std::ffi::{c_void, OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::com::Guid;
    use crate::paths::selection::{self, Rejection};
    use crate::paths::{filter_and_dedup, write_invocation_file};

    type Hresult = i32;
    type Ptr = *mut c_void;

    const IID_IUNKNOWN: CommandGuid = CommandGuid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    const IID_ICLASS_FACTORY: CommandGuid = CommandGuid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    /// `{A08CE4D0-FA25-44AB-B57C-C7B1C323E0B9}`
    pub const IID_IEXPLORER_COMMAND: CommandGuid = CommandGuid(
        0xA08C_E4D0,
        0xFA25,
        0x44AB,
        [0xB5, 0x7C, 0xC7, 0xB1, 0xC3, 0x23, 0xE0, 0xB9],
    );
    /// `{A88826F8-186F-4987-AADE-EA0CEF8FBFE8}`
    pub const IID_IENUM_EXPLORER_COMMAND: CommandGuid = CommandGuid(
        0xA888_26F8,
        0x186F,
        0x4987,
        [0xAA, 0xDE, 0xEA, 0x0C, 0xEF, 0x8F, 0xBF, 0xE8],
    );

    const S_OK: Hresult = 0;
    const S_FALSE: Hresult = 1;
    const E_NOTIMPL: Hresult = 0x8000_4001_u32 as i32;
    const E_NOINTERFACE: Hresult = 0x8000_4002_u32 as i32;
    const E_POINTER: Hresult = 0x8000_4003_u32 as i32;
    const E_FAIL: Hresult = 0x8000_4005_u32 as i32;
    const E_OUTOFMEMORY: Hresult = 0x8007_000E_u32 as i32;
    const E_INVALIDARG: Hresult = 0x8007_0057_u32 as i32;
    const CLASS_E_NOAGGREGATION: Hresult = 0x8004_0110_u32 as i32;
    const CLASS_E_CLASSNOTAVAILABLE: Hresult = 0x8004_0111_u32 as i32;

    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
    const VK_SHIFT: i32 = 0x10;
    const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
    const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
    static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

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

    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemAlloc(cb: usize) -> Ptr;
        fn CoTaskMemFree(pv: Ptr);
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetKeyState(n_virt_key: i32) -> i16;
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleExW(
            dw_flags: u32,
            lp_module_name: *const c_void,
            ph_module: *mut Ptr,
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

    #[inline]
    fn from_com_guid(g: &Guid) -> CommandGuid {
        CommandGuid(g.0, g.1, g.2, g.3)
    }

    fn is_shift_pressed() -> bool {
        // SAFETY: GetKeyState takes a virtual-key code and has no pointer preconditions.
        unsafe { (GetKeyState(VK_SHIFT) as u16 & 0x8000) != 0 }
    }

    unsafe fn alloc_cotask_wide(text: &str) -> *mut u16 {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len().saturating_mul(std::mem::size_of::<u16>());
        let mem = CoTaskMemAlloc(bytes) as *mut u16;
        if mem.is_null() {
            return std::ptr::null_mut();
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), mem, units.len());
        mem
    }

    fn resolve_bin_dir() -> Option<PathBuf> {
        let mut hmod: Ptr = std::ptr::null_mut();
        // SAFETY: Passing a function address inside this module with FROM_ADDRESS | UNCHANGED_REFCOUNT.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                resolve_bin_dir as *const c_void,
                &mut hmod,
            )
        };
        let mut buf = vec![0u16; 32_768];
        let target_mod = if ok != 0 { hmod } else { std::ptr::null_mut() };
        // SAFETY: `target_mod` is null or our HMODULE; `buf` is writable.
        let len =
            unsafe { GetModuleFileNameW(target_mod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
        }
        let dll_path = PathBuf::from(OsString::from_wide(&buf[..len]));
        dll_path.parent().map(Path::to_path_buf)
    }

    fn wide_z_path(p: &Path) -> Vec<u16> {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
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

    /// Inspect `IShellItemArray` count cheaply for `GetState`.
    unsafe fn inspect_selection_state(array: Ptr) -> SelectionState {
        if array.is_null() {
            return SelectionState::Empty;
        }
        let vtbl = *(array as *const *const usize);
        let get_count: unsafe extern "system" fn(Ptr, *mut u32) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*vtbl.add(7));
        let mut count = 0u32;
        if get_count(array, &mut count) != S_OK || count == 0 {
            return SelectionState::Empty;
        }
        if count as usize > selection::MAX_INPUT_PATHS {
            return SelectionState::TooLarge;
        }
        SelectionState::Valid
    }

    /// Extract validated filesystem paths from an `IShellItemArray` using the
    /// shared `selection` budget and root-filtering rules.
    unsafe fn extract_paths_from_shell_item_array(array: Ptr) -> Result<Vec<PathBuf>, Rejection> {
        if array.is_null() {
            return Err(Rejection::Invalid);
        }
        let arr_vtbl = *(array as *const *const usize);
        let get_count: unsafe extern "system" fn(Ptr, *mut u32) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(7));
        let get_item_at: unsafe extern "system" fn(Ptr, u32, *mut Ptr) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(8));

        let mut count: u32 = 0;
        if get_count(array, &mut count) != S_OK || count == 0 {
            return Err(Rejection::Invalid);
        }
        if count as usize > selection::MAX_INPUT_PATHS {
            return Err(Rejection::TooLarge);
        }

        let mut budget = selection::Budget::default();
        let mut paths = Vec::with_capacity(count as usize);
        for idx in 0..count {
            let mut item: Ptr = std::ptr::null_mut();
            if get_item_at(array, idx, &mut item) != S_OK || item.is_null() {
                return Err(Rejection::Invalid);
            }
            let item_vtbl = *(item as *const *const usize);
            let item_release: unsafe extern "system" fn(Ptr) -> u32 =
                std::mem::transmute_copy::<usize, _>(&*item_vtbl.add(2));
            let get_display_name: unsafe extern "system" fn(Ptr, u32, *mut *mut u16) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*item_vtbl.add(5));

            let mut pwstr: *mut u16 = std::ptr::null_mut();
            let path = if get_display_name(item, SIGDN_FILESYSPATH, &mut pwstr) == S_OK
                && !pwstr.is_null()
            {
                let len = (0..=selection::MAX_PATH_UNITS).find(|&n| *pwstr.add(n) == 0);
                let parsed = len.filter(|&n| n != 0).map(|n| {
                    let slice = std::slice::from_raw_parts(pwstr, n);
                    PathBuf::from(OsString::from_wide(slice))
                });
                CoTaskMemFree(pwstr as Ptr);
                parsed
            } else {
                None
            };
            item_release(item);

            let path = path.ok_or(Rejection::Invalid)?;
            let units_len = path.as_os_str().encode_wide().count();
            budget.add_units(units_len).ok_or(Rejection::TooLarge)?;
            paths.push(path);
        }

        if !selection::complete(&paths, paths.len()) {
            return Err(Rejection::Invalid);
        }
        let filtered = filter_and_dedup(paths);
        if filtered.is_empty() {
            return Err(Rejection::Invalid);
        }
        Ok(filtered)
    }

    unsafe fn launch_action(action: MenuAction, paths: &[PathBuf]) -> Hresult {
        let Some(bin_dir) = resolve_bin_dir() else {
            return E_FAIL;
        };
        let Ok(handoff_file) = write_invocation_file(paths) else {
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
    }

    // -------------------------------------------------------------------------
    // IExplorerCommand COM object
    // -------------------------------------------------------------------------

    #[repr(C)]
    struct ExplorerCommandVtbl {
        query_interface: unsafe extern "system" fn(Ptr, *const CommandGuid, *mut Ptr) -> Hresult,
        add_ref: unsafe extern "system" fn(Ptr) -> u32,
        release: unsafe extern "system" fn(Ptr) -> u32,
        get_title: unsafe extern "system" fn(Ptr, Ptr, *mut *mut u16) -> Hresult,
        get_icon: unsafe extern "system" fn(Ptr, Ptr, *mut *mut u16) -> Hresult,
        get_tool_tip: unsafe extern "system" fn(Ptr, Ptr, *mut *mut u16) -> Hresult,
        get_canonical_name: unsafe extern "system" fn(Ptr, *mut CommandGuid) -> Hresult,
        get_state: unsafe extern "system" fn(Ptr, Ptr, i32, *mut u32) -> Hresult,
        invoke: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> Hresult,
        get_flags: unsafe extern "system" fn(Ptr, *mut u32) -> Hresult,
        enum_sub_commands: unsafe extern "system" fn(Ptr, *mut Ptr) -> Hresult,
    }

    #[repr(C)]
    struct ZapExplorerCommand {
        vtbl: *const ExplorerCommandVtbl,
        refs: AtomicU32,
        kind: CommandKind,
    }

    static EXPLORER_COMMAND_VTBL: ExplorerCommandVtbl = ExplorerCommandVtbl {
        query_interface: ec_query_interface,
        add_ref: ec_add_ref,
        release: ec_release,
        get_title: ec_get_title,
        get_icon: ec_get_icon,
        get_tool_tip: ec_get_tool_tip,
        get_canonical_name: ec_get_canonical_name,
        get_state: ec_get_state,
        invoke: ec_invoke,
        get_flags: ec_get_flags,
        enum_sub_commands: ec_enum_sub_commands,
    };

    impl Drop for ZapExplorerCommand {
        fn drop(&mut self) {
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        }
    }

    impl ZapExplorerCommand {
        fn new_com(kind: CommandKind) -> *mut Self {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            Box::into_raw(Box::new(Self {
                vtbl: &EXPLORER_COMMAND_VTBL,
                refs: AtomicU32::new(1),
                kind,
            }))
        }
    }

    unsafe extern "system" fn ec_query_interface(
        this: Ptr,
        riid: *const CommandGuid,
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
            let iid = *riid;
            if iid == IID_IUNKNOWN || iid == IID_IEXPLORER_COMMAND {
                *ppv = this;
                (*(this as *const ZapExplorerCommand))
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

    unsafe extern "system" fn ec_add_ref(this: Ptr) -> u32 {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() {
                return 0;
            }
            (*(this as *const ZapExplorerCommand))
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }))
        .unwrap_or(0)
    }

    unsafe extern "system" fn ec_release(this: Ptr) -> u32 {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() {
                return 0;
            }
            let left = (*(this as *const ZapExplorerCommand))
                .refs
                .fetch_sub(1, Ordering::AcqRel)
                - 1;
            if left == 0 {
                drop(Box::from_raw(this as *mut ZapExplorerCommand));
            }
            left
        }))
        .unwrap_or(0)
    }

    unsafe extern "system" fn ec_get_title(
        this: Ptr,
        _psi_item_array: Ptr,
        ppsz_name: *mut *mut u16,
    ) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || ppsz_name.is_null() {
                return E_POINTER;
            }
            *ppsz_name = std::ptr::null_mut();
            let obj = &*(this as *const ZapExplorerCommand);
            let cfg = ShellMenuConfig::load();
            let Some(title) = obj.kind.title(&cfg) else {
                return E_NOTIMPL;
            };
            let wide = alloc_cotask_wide(title);
            if wide.is_null() {
                return E_OUTOFMEMORY;
            }
            *ppsz_name = wide;
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn ec_get_icon(
        this: Ptr,
        _psi_item_array: Ptr,
        ppsz_icon: *mut *mut u16,
    ) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || ppsz_icon.is_null() {
                return E_POINTER;
            }
            *ppsz_icon = std::ptr::null_mut();
            let obj = &*(this as *const ZapExplorerCommand);
            if obj.kind == CommandKind::Separator {
                return E_NOTIMPL;
            }
            let cfg = ShellMenuConfig::load();
            let Some(bin_dir) = resolve_bin_dir() else {
                return E_NOTIMPL;
            };
            let Some(spec) = icon_spec_for(obj.kind, &cfg, &bin_dir) else {
                return E_NOTIMPL;
            };
            let wide = alloc_cotask_wide(&spec);
            if wide.is_null() {
                return E_OUTOFMEMORY;
            }
            *ppsz_icon = wide;
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn ec_get_tool_tip(
        this: Ptr,
        _psi_item_array: Ptr,
        ppsz_infotip: *mut *mut u16,
    ) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || ppsz_infotip.is_null() {
                return E_POINTER;
            }
            *ppsz_infotip = std::ptr::null_mut();
            let obj = &*(this as *const ZapExplorerCommand);
            let cfg = ShellMenuConfig::load();
            let Some(tip) = obj.kind.tooltip(&cfg) else {
                return E_NOTIMPL;
            };
            let wide = alloc_cotask_wide(tip);
            if wide.is_null() {
                return E_OUTOFMEMORY;
            }
            *ppsz_infotip = wide;
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn ec_get_canonical_name(
        this: Ptr,
        pguid_command_name: *mut CommandGuid,
    ) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || pguid_command_name.is_null() {
                return E_POINTER;
            }
            let obj = &*(this as *const ZapExplorerCommand);
            *pguid_command_name = obj.kind.canonical_guid();
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn ec_get_state(
        this: Ptr,
        psi_item_array: Ptr,
        _f_ok_to_be_slow: i32,
        p_cmd_state: *mut u32,
    ) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || p_cmd_state.is_null() {
                return E_POINTER;
            }
            let obj = &*(this as *const ZapExplorerCommand);
            let cfg = ShellMenuConfig::load();
            let selection = inspect_selection_state(psi_item_array);
            *p_cmd_state = obj.kind.state(&cfg, selection, is_shift_pressed());
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn ec_invoke(this: Ptr, psi_item_array: Ptr, _pbc: Ptr) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() {
                return E_POINTER;
            }
            let obj = &*(this as *const ZapExplorerCommand);
            let CommandKind::Action(action) = obj.kind else {
                return E_NOTIMPL;
            };
            let Ok(paths) = extract_paths_from_shell_item_array(psi_item_array) else {
                return E_INVALIDARG;
            };
            launch_action(action, &paths)
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn ec_get_flags(this: Ptr, p_flags: *mut u32) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || p_flags.is_null() {
                return E_POINTER;
            }
            let obj = &*(this as *const ZapExplorerCommand);
            *p_flags = obj.kind.flags();
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn ec_enum_sub_commands(this: Ptr, pp_enum: *mut Ptr) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || pp_enum.is_null() {
                return E_POINTER;
            }
            *pp_enum = std::ptr::null_mut();
            let obj = &*(this as *const ZapExplorerCommand);
            if obj.kind != CommandKind::Root {
                return E_NOTIMPL;
            }
            let cfg = ShellMenuConfig::load();
            let items = subcommands_for(&cfg);
            *pp_enum = ZapEnumExplorerCommand::new_com(items) as Ptr;
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    // -------------------------------------------------------------------------
    // IEnumExplorerCommand COM object
    // -------------------------------------------------------------------------

    #[repr(C)]
    struct EnumExplorerCommandVtbl {
        query_interface: unsafe extern "system" fn(Ptr, *const CommandGuid, *mut Ptr) -> Hresult,
        add_ref: unsafe extern "system" fn(Ptr) -> u32,
        release: unsafe extern "system" fn(Ptr) -> u32,
        next: unsafe extern "system" fn(Ptr, u32, *mut Ptr, *mut u32) -> Hresult,
        skip: unsafe extern "system" fn(Ptr, u32) -> Hresult,
        reset: unsafe extern "system" fn(Ptr) -> Hresult,
        clone: unsafe extern "system" fn(Ptr, *mut Ptr) -> Hresult,
    }

    #[repr(C)]
    struct ZapEnumExplorerCommand {
        vtbl: *const EnumExplorerCommandVtbl,
        refs: AtomicU32,
        items: Vec<CommandKind>,
        index: Cell<usize>,
    }

    static ENUM_EXPLORER_COMMAND_VTBL: EnumExplorerCommandVtbl = EnumExplorerCommandVtbl {
        query_interface: enum_query_interface,
        add_ref: enum_add_ref,
        release: enum_release,
        next: enum_next,
        skip: enum_skip,
        reset: enum_reset,
        clone: enum_clone,
    };

    impl Drop for ZapEnumExplorerCommand {
        fn drop(&mut self) {
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        }
    }

    impl ZapEnumExplorerCommand {
        fn new_com(items: Vec<CommandKind>) -> *mut Self {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            Box::into_raw(Box::new(Self {
                vtbl: &ENUM_EXPLORER_COMMAND_VTBL,
                refs: AtomicU32::new(1),
                items,
                index: Cell::new(0),
            }))
        }
    }

    unsafe extern "system" fn enum_query_interface(
        this: Ptr,
        riid: *const CommandGuid,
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
            let iid = *riid;
            if iid == IID_IUNKNOWN || iid == IID_IENUM_EXPLORER_COMMAND {
                *ppv = this;
                (*(this as *const ZapEnumExplorerCommand))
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

    unsafe extern "system" fn enum_add_ref(this: Ptr) -> u32 {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() {
                return 0;
            }
            (*(this as *const ZapEnumExplorerCommand))
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }))
        .unwrap_or(0)
    }

    unsafe extern "system" fn enum_release(this: Ptr) -> u32 {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() {
                return 0;
            }
            let left = (*(this as *const ZapEnumExplorerCommand))
                .refs
                .fetch_sub(1, Ordering::AcqRel)
                - 1;
            if left == 0 {
                drop(Box::from_raw(this as *mut ZapEnumExplorerCommand));
            }
            left
        }))
        .unwrap_or(0)
    }

    unsafe extern "system" fn enum_next(
        this: Ptr,
        celt: u32,
        p_ui_command: *mut Ptr,
        pcelt_fetched: *mut u32,
    ) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || p_ui_command.is_null() {
                return E_POINTER;
            }
            if celt > 1 && pcelt_fetched.is_null() {
                return E_INVALIDARG;
            }
            let obj = &*(this as *const ZapEnumExplorerCommand);
            let mut idx = obj.index.get();
            let mut fetched = 0u32;
            while fetched < celt && idx < obj.items.len() {
                *p_ui_command.add(fetched as usize) =
                    ZapExplorerCommand::new_com(obj.items[idx]) as Ptr;
                idx += 1;
                fetched += 1;
            }
            obj.index.set(idx);
            if !pcelt_fetched.is_null() {
                *pcelt_fetched = fetched;
            }
            if fetched == celt {
                S_OK
            } else {
                S_FALSE
            }
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn enum_skip(this: Ptr, celt: u32) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() {
                return E_POINTER;
            }
            let obj = &*(this as *const ZapEnumExplorerCommand);
            let next = obj.index.get().saturating_add(celt as usize);
            if next <= obj.items.len() {
                obj.index.set(next);
                S_OK
            } else {
                obj.index.set(obj.items.len());
                S_FALSE
            }
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn enum_reset(this: Ptr) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() {
                return E_POINTER;
            }
            let obj = &*(this as *const ZapEnumExplorerCommand);
            obj.index.set(0);
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    unsafe extern "system" fn enum_clone(this: Ptr, ppenum: *mut Ptr) -> Hresult {
        catch_unwind(AssertUnwindSafe(|| {
            if this.is_null() || ppenum.is_null() {
                return E_POINTER;
            }
            let obj = &*(this as *const ZapEnumExplorerCommand);
            let cloned = ZapEnumExplorerCommand::new_com(obj.items.clone());
            (*cloned).index.set(obj.index.get());
            *ppenum = cloned as Ptr;
            S_OK
        }))
        .unwrap_or(E_FAIL)
    }

    // -------------------------------------------------------------------------
    // IClassFactory for CLSID_EXPLORER_COMMAND
    // -------------------------------------------------------------------------

    #[repr(C)]
    struct ClassFactoryVtbl {
        query_interface: unsafe extern "system" fn(Ptr, *const CommandGuid, *mut Ptr) -> Hresult,
        add_ref: unsafe extern "system" fn(Ptr) -> u32,
        release: unsafe extern "system" fn(Ptr) -> u32,
        create_instance:
            unsafe extern "system" fn(Ptr, Ptr, *const CommandGuid, *mut Ptr) -> Hresult,
        lock_server: unsafe extern "system" fn(Ptr, i32) -> Hresult,
    }

    #[repr(C)]
    struct ExplorerCommandFactory {
        vtbl: *const ClassFactoryVtbl,
        refs: AtomicU32,
    }

    static FACTORY_VTBL: ClassFactoryVtbl = ClassFactoryVtbl {
        query_interface: cf_query_interface,
        add_ref: cf_add_ref,
        release: cf_release,
        create_instance: cf_create_instance,
        lock_server: cf_lock_server,
    };

    impl Drop for ExplorerCommandFactory {
        fn drop(&mut self) {
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        }
    }

    impl ExplorerCommandFactory {
        fn new_com() -> *mut Self {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            Box::into_raw(Box::new(Self {
                vtbl: &FACTORY_VTBL,
                refs: AtomicU32::new(1),
            }))
        }
    }

    unsafe extern "system" fn cf_query_interface(
        this: Ptr,
        riid: *const CommandGuid,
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
            let iid = *riid;
            if iid == IID_IUNKNOWN || iid == IID_ICLASS_FACTORY {
                *ppv = this;
                (*(this as *const ExplorerCommandFactory))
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
            (*(this as *const ExplorerCommandFactory))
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
            let left = (*(this as *const ExplorerCommandFactory))
                .refs
                .fetch_sub(1, Ordering::AcqRel)
                - 1;
            if left == 0 {
                drop(Box::from_raw(this as *mut ExplorerCommandFactory));
            }
            left
        }))
        .unwrap_or(0)
    }

    unsafe extern "system" fn cf_create_instance(
        _this: Ptr,
        outer: Ptr,
        riid: *const CommandGuid,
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
            let cmd = ZapExplorerCommand::new_com(CommandKind::Root) as Ptr;
            let hr = ec_query_interface(cmd, riid, ppv);
            ec_release(cmd);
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

    /// Return `true` when no `IExplorerCommand` / `IEnumExplorerCommand`
    /// objects or class-factory locks remain active.
    pub fn can_unload_now() -> bool {
        ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0
    }

    /// COM class-factory entry point for [`CLSID_EXPLORER_COMMAND`].
    ///
    /// # Safety
    /// `rclsid`, `riid`, and `ppv` must point to valid memory owned by the caller.
    pub unsafe fn get_class_object(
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
            if from_com_guid(&*rclsid) != CLSID_EXPLORER_COMMAND {
                return CLASS_E_CLASSNOTAVAILABLE;
            }
            let riid_cmd = from_com_guid(&*riid);
            let factory = ExplorerCommandFactory::new_com() as Ptr;
            let hr = cf_query_interface(factory, &riid_cmd, ppv);
            cf_release(factory);
            hr
        }))
        .unwrap_or(E_FAIL)
    }
}

#[cfg(windows)]
pub use win::{
    can_unload_now, get_class_object, IID_IENUM_EXPLORER_COMMAND, IID_IEXPLORER_COMMAND,
};
