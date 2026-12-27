//! Explorer context-menu registration (per user, `HKCU\Software\Classes`).
//!
//! File and folder verbs use out-of-process IDropTarget servers. No Zap DLL
//! is required inside the shell. Windows 11 may group these under Show more options.
//! Applying settings removes every legacy and current key first so switching
//! modes or upgrading never leaves stale entries behind.
//!
//! Safety: the folder-background entry targets the folder being viewed, so
//! it only ever opens the confirmation dialog — never a silent delete.

use crate::settings::{Language, MenuLayout, Settings};
use std::path::{Path, PathBuf};

pub const CLASSES: &str = r"Software\Classes";
const BACKGROUND_SHELL: &str = r"Directory\Background\shell";
#[cfg(test)]
const EXPLORER_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";

pub const CLSID_SHELL_EXT: &str = "{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F30}";
pub const CLSID_EXPLORER_COMMAND: &str = "{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F31}";
const STAR_HANDLER: &str = r"*\shellex\ContextMenuHandlers\Zap";
const DIR_HANDLER: &str = r"Directory\shellex\ContextMenuHandlers\Zap";
const ALL_OBJ_HANDLER: &str = r"AllFilesystemObjects\shellex\ContextMenuHandlers\Zap";

/// Native Windows shell icon resources used for distinct per-action visual cues.
pub const ICON_RECYCLE: &str = r"%SystemRoot%\System32\imageres.dll,-55";
pub const ICON_PERMANENT_DELETE: &str = r"%SystemRoot%\System32\imageres.dll,-89";
pub const ICON_SWEEP: &str = r"%SystemRoot%\System32\imageres.dll,-165";

/// Every key Zap (or its predecessor turbo-delete) may have created,
/// relative to `HKCU\Software\Classes`.
#[cfg_attr(not(windows), allow(dead_code))]
const ALL_KNOWN_KEYS: &[&str] = &[
    STAR_HANDLER,
    DIR_HANDLER,
    ALL_OBJ_HANDLER,
    r"CLSID\{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F30}",
    r"CLSID\{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F31}",
    r"Directory\Background\shell\zap",
    r"Directory\Background\shell\zap_contents",
    r"Directory\Background\shell\zap_sweep",
    r"AllFilesystemObjects\shell\zap",
    r"AllFilesystemObjects\shell\zap-1-dialog",
    r"AllFilesystemObjects\shell\zap-2-recycle",
    r"AllFilesystemObjects\shell\zap-3-delete",
    r"*\shell\zap",
    r"Directory\shell\zap",
    r"*\shell\zap-1-dialog",
    r"*\shell\zap-2-recycle",
    r"*\shell\zap-3-delete",
    r"Directory\shell\zap-1-dialog",
    r"Directory\shell\zap-2-recycle",
    r"Directory\shell\zap-3-delete",
    r"Directory\shell\turbo-delete",
    r"Directory\Background\shell\turbo-delete",
    r"*\shell\turbo-delete",
    r"AllFilesystemObjects\shell\turbo-delete",
    r"CLSID\{2A7821B3-9307-4DBB-9AF0-F2716E22B637}",
    r"CLSID\{B677B570-29D2-4BD8-91F6-4895E54DAAB8}",
    r"CLSID\{8BBF7D6E-160A-4099-B3A3-9A74277386F7}",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegValue {
    Str(String),
    Dword(u32),
}

/// One registry key to create under HKCU, with its values (`""` = default).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeySpec {
    pub path: String,
    pub values: Vec<(String, RegValue)>,
}

impl KeySpec {
    fn new(path: String) -> Self {
        Self {
            path,
            values: Vec::new(),
        }
    }

    fn str(mut self, name: &str, value: impl Into<String>) -> Self {
        self.values
            .push((name.to_owned(), RegValue::Str(value.into())));
        self
    }
}

/// Executables and shell extension DLL the menu registrations point at.
#[derive(Clone, Debug)]
pub struct MenuTargets {
    pub zapg: PathBuf,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub zapw: PathBuf,
    pub zap_shell: PathBuf,
}

impl MenuTargets {
    /// `zapg.exe`, `zapw.exe`, and `zap_shell.dll` next to the running executable.
    pub fn beside_current_exe() -> std::io::Result<Self> {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().unwrap_or(Path::new("."));
        Ok(Self {
            zapg: dir.join("zapg.exe"),
            zapw: dir.join("zapw.exe"),
            zap_shell: dir.join("zap_shell.dll"),
        })
    }
}

struct Labels {
    dialog: &'static str,
    recycle: &'static str,
    quick: &'static str,
    background: &'static str,
    background_contents: &'static str,
    background_sweep: &'static str,
}

fn labels(language: Language, layout: MenuLayout) -> Labels {
    match (language.resolve(), layout) {
        // Labels say exactly what happens: "…" = a window opens first;
        // the quick action states that nothing asks for confirmation.
        (Language::Russian, MenuLayout::Submenu) => Labels {
            dialog: "Удалить с подтверждением…",
            recycle: "Переместить в корзину",
            quick: "Удалить навсегда (без подтверждения)",
            background: "Zap: удалить открытую папку…",
            background_contents: "Zap: очистить содержимое этой папки…",
            background_sweep: "Zap: очистить артефакты сборки…",
        },
        (Language::Russian, MenuLayout::Flat) => Labels {
            dialog: "Zap: удалить с подтверждением…",
            recycle: "Zap: переместить в корзину",
            quick: "Zap: удалить навсегда (без подтверждения)",
            background: "Zap: удалить открытую папку…",
            background_contents: "Zap: очистить содержимое этой папки…",
            background_sweep: "Zap: очистить артефакты сборки…",
        },
        (_, MenuLayout::Submenu) => Labels {
            dialog: "Delete with confirmation…",
            recycle: "Move to Recycle Bin",
            quick: "Delete permanently (no confirmation)",
            background: "Zap: Delete open folder…",
            background_contents: "Zap: Empty this folder…",
            background_sweep: "Zap: Clean dev artifacts…",
        },
        (_, MenuLayout::Flat) => Labels {
            dialog: "Zap: Delete with confirmation…",
            recycle: "Zap: Move to Recycle Bin",
            quick: "Zap: Delete permanently (no confirmation)",
            background: "Zap: Delete open folder…",
            background_contents: "Zap: Empty this folder…",
            background_sweep: "Zap: Clean dev artifacts…",
        },
    }
}

fn quoted(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

/// Registry keys for `settings`. Pure: no registry access, so it is unit
/// tested directly.
pub fn plan(settings: &Settings, targets: &MenuTargets) -> Vec<KeySpec> {
    let menu = &settings.menu;
    let mut keys = Vec::new();
    if !menu.enabled {
        return keys;
    }
    let text = labels(settings.language, menu.layout);
    let has_item_actions = menu.show_dialog || menu.show_recycle || menu.show_quick_delete;

    if has_item_actions {
        let grouped = menu.layout == MenuLayout::Submenu;
        let zap_icon = format!("{},0", quoted(&targets.zapg));
        let decorate = |mut item: KeySpec, top_level: bool, icon: &str| {
            if menu.icons {
                item = item.str("Icon", icon);
            }
            if menu.shift_only && top_level {
                item = item.str("Extended", "");
            }
            item.str("MultiSelectModel", "Player")
        };
        // Not "*": for a shortcut Explorer hands those verbs the target, so
        // deleting a .lnk would delete the file it points to.
        let surfaces = ["AllFilesystemObjects"];
        if grouped {
            for surface in surfaces {
                keys.push(decorate(
                    KeySpec::new(format!(r"{CLASSES}\{surface}\shell\zap"))
                        .str("MUIVerb", "Zap")
                        .str("SubCommands", ""),
                    true,
                    &zap_icon,
                ));
            }
        }
        for (enabled, suffix, label, exe, arg, clsid, icon) in [
            (
                menu.show_dialog,
                "zap-1-dialog",
                text.dialog,
                &targets.zapg,
                "dialog",
                "{2A7821B3-9307-4DBB-9AF0-F2716E22B637}",
                zap_icon.as_str(),
            ),
            (
                menu.show_recycle,
                "zap-2-recycle",
                text.recycle,
                &targets.zapw,
                "recycle",
                "{B677B570-29D2-4BD8-91F6-4895E54DAAB8}",
                ICON_RECYCLE,
            ),
            (
                menu.show_quick_delete,
                "zap-3-delete",
                text.quick,
                &targets.zapw,
                "delete",
                "{8BBF7D6E-160A-4099-B3A3-9A74277386F7}",
                ICON_PERMANENT_DELETE,
            ),
        ] {
            if !enabled {
                continue;
            }
            keys.push(
                KeySpec::new(format!(r"{CLASSES}\CLSID\{clsid}\LocalServer32"))
                    .str("", format!("{} --com-server {arg}", quoted(exe))),
            );
            for surface in surfaces {
                let branch = if grouped { r"zap\shell\" } else { "" };
                let path = format!(r"{CLASSES}\{surface}\shell\{branch}{suffix}");
                let mut verb = decorate(
                    KeySpec::new(path.clone()).str("MUIVerb", label),
                    !grouped,
                    icon,
                );
                if grouped && arg == "delete" && (menu.show_dialog || menu.show_recycle) {
                    verb = verb.str("SeparatorBefore", "");
                }
                keys.push(verb);
                keys.push(KeySpec::new(format!(r"{path}\DropTarget")).str("CLSID", clsid));
            }
        }
    }

    if menu.show_background {
        let zapg = quoted(&targets.zapg);
        let path = format!(r"{CLASSES}\{BACKGROUND_SHELL}\zap");
        let mut item = KeySpec::new(path.clone())
            .str("MUIVerb", text.background)
            .str("Position", "Bottom");
        if menu.icons {
            item = item.str("Icon", format!("{zapg},0"));
        }
        if menu.shift_only {
            item = item.str("Extended", "");
        }
        keys.push(item);
        // Append `\.` inside quotes so drive roots (`%V` = `C:\`) expand to
        // `"C:\\."` instead of `"C:\"`, where `\"` would escape the closing
        // quote in Windows command-line parsing.
        keys.push(KeySpec::new(format!(r"{path}\command")).str("", format!(r#"{zapg} "%V\.""#)));
    }

    if menu.show_background_contents {
        let zapg = quoted(&targets.zapg);
        let path = format!(r"{CLASSES}\{BACKGROUND_SHELL}\zap_contents");
        let mut item = KeySpec::new(path.clone())
            .str("MUIVerb", text.background_contents)
            .str("Position", "Bottom");
        if menu.icons {
            item = item.str("Icon", format!("{zapg},0"));
        }
        if menu.shift_only {
            item = item.str("Extended", "");
        }
        keys.push(item);
        // Always open the confirmation dialog with --contents-only; never delete silently.
        keys.push(
            KeySpec::new(format!(r"{path}\command"))
                .str("", format!(r#"{zapg} --contents-only "%V\.""#)),
        );
    }

    if menu.show_background_sweep {
        let zapg = quoted(&targets.zapg);
        let path = format!(r"{CLASSES}\{BACKGROUND_SHELL}\zap_sweep");
        let mut item = KeySpec::new(path.clone())
            .str("MUIVerb", text.background_sweep)
            .str("Position", "Bottom");
        if menu.icons {
            item = item.str("Icon", ICON_SWEEP);
        }
        if menu.shift_only {
            item = item.str("Extended", "");
        }
        keys.push(item);
        // Always open the read-only Sweep scanner; never delete automatically.
        keys.push(
            KeySpec::new(format!(r"{path}\command")).str("", format!(r#"{zapg} --sweep "%V\.""#)),
        );
    }

    keys
}

/// One line of the file/folder context menu as Explorer will show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewEntry {
    pub label: String,
    /// 0 = top-level entry, 1 = inside the "Zap" submenu.
    pub depth: u8,
    pub icon: bool,
    pub submenu: bool,
    pub separator_before: bool,
}

/// What the file/folder menu will look like, matching [`zap_shell`] rendering.
pub fn preview(settings: &Settings) -> Vec<PreviewEntry> {
    let menu = &settings.menu;
    if !menu.enabled {
        return Vec::new();
    }
    let text = labels(settings.language, menu.layout);
    let mut actions: Vec<(&str, bool)> = Vec::new();
    if menu.show_dialog {
        actions.push((text.dialog, false));
    }
    if menu.show_recycle {
        actions.push((text.recycle, false));
    }
    if menu.show_quick_delete {
        let sep = menu.layout == MenuLayout::Submenu && !actions.is_empty();
        actions.push((text.quick, sep));
    }
    if actions.is_empty() {
        return Vec::new();
    }

    let mut entries = Vec::with_capacity(actions.len() + 1);
    let depth = match menu.layout {
        MenuLayout::Submenu => {
            entries.push(PreviewEntry {
                label: "Zap".to_owned(),
                depth: 0,
                icon: menu.icons,
                submenu: true,
                separator_before: false,
            });
            1
        }
        MenuLayout::Flat => 0,
    };
    for (label, separator_before) in actions {
        entries.push(PreviewEntry {
            label: label.to_owned(),
            depth,
            icon: menu.icons,
            submenu: false,
            separator_before,
        });
    }
    entries
}

/// Notify Windows Explorer that shell associations / handlers changed.
#[cfg(windows)]
fn notify_shell_assoc_changed() {
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_FLUSHNOWAIT: u32 = 0x2000; // SHCNF_FLUSHNOWAIT: do not re-enter Explorer synchronously
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(
            w_event_id: i32,
            u_flags: u32,
            dw_item1: *const std::ffi::c_void,
            dw_item2: *const std::ffi::c_void,
        );
    }
    // SAFETY: Null pointers with SHCNE_ASSOCCHANGED | SHCNF_FLUSHNOWAIT are documented by Win32.
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED,
            SHCNF_FLUSHNOWAIT,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

/// Remove all Zap menu entries, then register the ones `settings` asks for.
#[cfg(windows)]
pub fn apply(settings: &Settings, targets: &MenuTargets) -> std::io::Result<()> {
    let keys = plan(settings, targets);
    for exe in [&targets.zapg, &targets.zapw] {
        if keys.iter().any(|key| {
            key.values.iter().any(
                |(_, value)| matches!(value, RegValue::Str(text) if text.starts_with(&quoted(exe))),
            )
        }) && (!exe.is_absolute() || exe.to_str().is_none() || !exe.is_file())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Invalid menu executable: {}", exe.display()),
            ));
        }
    }
    replace(&keys)
}

/// The Explorer-wide MultipleInvokePromptMinimum has no ownership marker.
/// Even a matching value is not evidence that Zap created it.
#[cfg(windows)]
pub fn unregister() -> std::io::Result<()> {
    replace(&[])
}

#[cfg(windows)]
fn replace(keys: &[KeySpec]) -> std::io::Result<()> {
    preflight(keys)?;
    registry::replace(keys)?;
    notify_shell_assoc_changed();
    Ok(())
}

#[cfg(any(windows, test))]
fn preflight(keys: &[KeySpec]) -> std::io::Result<()> {
    for key in keys {
        let owned = ALL_KNOWN_KEYS.iter().any(|root| {
            key.path
                .strip_prefix(&format!(r"{CLASSES}\{root}"))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
        });
        if !owned
            || key.path.contains('\0')
            || key.values.iter().any(|(name, value)| {
                name.contains('\0') || matches!(value, RegValue::Str(text) if text.contains('\0'))
            })
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Invalid Zap registry plan",
            ));
        }
    }
    Ok(())
}

/// Whether any Zap entry is currently registered for files/folders.
#[cfg(windows)]
pub fn is_registered() -> bool {
    ALL_KNOWN_KEYS
        .iter()
        .filter(|key| !key.starts_with(r"CLSID\"))
        .any(|key| registry::key_exists(&format!(r"{CLASSES}\{key}")))
}

#[cfg(windows)]
mod registry {
    use super::{KeySpec, RegValue};
    use std::ffi::c_void;
    use std::io;

    type Hkey = *mut c_void;
    // Predefined handles are sign-extended 32-bit values.
    const HKEY_CURRENT_USER: Hkey = 0x8000_0001u32 as i32 as isize as Hkey;
    const KEY_READ: u32 = 0x2_0019;
    const KEY_WRITE: u32 = 0x2_0006;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegCreateKeyTransactedW(
            hkey: Hkey,
            sub_key: *const u16,
            reserved: u32,
            class: *const u16,
            options: u32,
            sam: u32,
            security: *const c_void,
            result: *mut Hkey,
            disposition: *mut u32,
            transaction: Hkey,
            extended: *const c_void,
        ) -> i32;
        fn RegOpenKeyExW(
            hkey: Hkey,
            sub_key: *const u16,
            options: u32,
            sam: u32,
            result: *mut Hkey,
        ) -> i32;
        fn RegSetValueExW(
            hkey: Hkey,
            name: *const u16,
            reserved: u32,
            kind: u32,
            data: *const u8,
            len: u32,
        ) -> i32;
        fn RegCloseKey(hkey: Hkey) -> i32;
        fn RegOpenKeyTransactedW(
            hkey: Hkey,
            path: *const u16,
            options: u32,
            access: u32,
            result: *mut Hkey,
            transaction: Hkey,
            extended: *const c_void,
        ) -> i32;
        fn RegDeleteKeyTransactedW(
            hkey: Hkey,
            path: *const u16,
            access: u32,
            reserved: u32,
            transaction: Hkey,
            extended: *const c_void,
        ) -> i32;
        fn RegEnumKeyExW(
            hkey: Hkey,
            index: u32,
            name: *mut u16,
            len: *mut u32,
            reserved: *mut u32,
            class: *mut u16,
            class_len: *mut u32,
            time: *mut c_void,
        ) -> i32;
    }
    #[link(name = "ktmw32")]
    extern "system" {
        fn CreateTransaction(
            attributes: *const c_void,
            id: *const c_void,
            options: u32,
            level: u32,
            flags: u32,
            timeout: u32,
            description: *const u16,
        ) -> Hkey;
        fn CommitTransaction(transaction: Hkey) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CloseHandle(handle: Hkey) -> i32;
    }

    // KTM keeps the before-image (including unknown value types/subkeys).
    // Closing the last uncommitted handle rolls back; never fall back to
    // nontransactional registration if the OS doesn't support transactions.
    struct Transaction(Hkey);
    impl Drop for Transaction {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    pub fn replace(keys: &[KeySpec]) -> io::Result<()> {
        let raw = unsafe {
            CreateTransaction(
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                std::ptr::null(),
            )
        };
        if raw as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        let tx = Transaction(raw);
        for root in super::ALL_KNOWN_KEYS {
            delete_tree(&tx, &format!(r"{}\{root}", super::CLASSES), 0)?;
        }
        for key in keys {
            write_key(&tx, key)?;
        }
        if unsafe { CommitTransaction(tx.0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn check(status: i32, what: &str, path: &str) -> io::Result<()> {
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            let err = io::Error::from_raw_os_error(status);
            Err(io::Error::new(
                err.kind(),
                format!("{what} HKCU\\{path}: {err}"),
            ))
        }
    }

    fn write_key(tx: &Transaction, spec: &KeySpec) -> io::Result<()> {
        let path = wide(&spec.path);
        let mut key: Hkey = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated path and out-pointer.
        let status = unsafe {
            RegCreateKeyTransactedW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_WRITE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
                tx.0,
                std::ptr::null(),
            )
        };
        check(status, "cannot create", &spec.path)?;

        let mut result = Ok(());
        for (name, value) in &spec.values {
            let name_w = wide(name);
            let (kind, bytes): (u32, Vec<u8>) = match value {
                RegValue::Str(text) => (
                    REG_SZ,
                    wide(text).iter().flat_map(|c| c.to_le_bytes()).collect(),
                ),
                RegValue::Dword(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
            };
            // SAFETY: `key` is open; buffers outlive the call.
            let status = unsafe {
                RegSetValueExW(
                    key,
                    name_w.as_ptr(),
                    0,
                    kind,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            };
            if let Err(err) = check(status, "cannot write", &spec.path) {
                result = Err(err);
                break;
            }
        }
        // SAFETY: `key` came from RegCreateKeyTransactedW.
        unsafe {
            RegCloseKey(key);
        }
        result
    }

    fn delete_tree(tx: &Transaction, path: &str, depth: usize) -> io::Result<()> {
        use std::ptr::{null, null_mut};
        if depth > 32 {
            return Err(io::Error::other("Unexpected registry tree depth"));
        }
        let name = wide(path);
        let mut handle = null_mut();
        // Open links themselves, not their targets. Enumerate in the same
        // transaction as the deletes so each remaining child is index 0.
        let status = unsafe {
            RegOpenKeyTransactedW(
                HKEY_CURRENT_USER,
                name.as_ptr(),
                8,
                KEY_READ,
                &mut handle,
                tx.0,
                null(),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(status, "cannot open", path)?;
        let children = (|| loop {
            let mut child = [0u16; 256];
            let mut len = child.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    handle,
                    0,
                    child.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if status == 259 {
                break Ok(());
            }
            check(status, "cannot enumerate", path)?;
            let child = String::from_utf16(&child[..len as usize])
                .map_err(|_| io::Error::other("Invalid registry key name"))?;
            if child.contains('\0') {
                return Err(io::Error::other("Embedded NUL in registry key"));
            }
            delete_tree(tx, &format!(r"{path}\{child}"), depth + 1)?;
        })();
        unsafe {
            RegCloseKey(handle);
        }
        children?;
        let status = unsafe {
            RegDeleteKeyTransactedW(HKEY_CURRENT_USER, name.as_ptr(), 0, 0, tx.0, null())
        };
        check(status, "cannot delete", path)
    }

    pub fn key_exists(path: &str) -> bool {
        let path_w = wide(path);
        let mut key: Hkey = std::ptr::null_mut();
        // SAFETY: valid path and out-pointer; the key is closed below.
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path_w.as_ptr(), 0, KEY_READ, &mut key) };
        if status == ERROR_SUCCESS {
            unsafe {
                RegCloseKey(key);
            }
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MenuSettings;

    #[test]
    fn preflight_rejects_unowned_and_truncated_writes() {
        let mut keys = plan(&english(MenuSettings::default()), &targets());
        preflight(&keys).unwrap();
        keys.push(KeySpec::new(EXPLORER_KEY.into()));
        assert!(preflight(&keys).is_err());
        keys.pop();
        keys[0].path.push('\0');
        assert!(preflight(&keys).is_err());
    }

    fn targets() -> MenuTargets {
        MenuTargets {
            zapg: PathBuf::from(r"C:\Zap\bin\zapg.exe"),
            zapw: PathBuf::from(r"C:\Zap\bin\zapw.exe"),
            zap_shell: PathBuf::from(r"C:\Zap\bin\zap_shell.dll"),
        }
    }

    fn english(menu: MenuSettings) -> Settings {
        Settings {
            language: Language::English,
            menu,
            ..Settings::default()
        }
    }

    fn find<'a>(keys: &'a [KeySpec], suffix: &str) -> Option<&'a KeySpec> {
        keys.iter().find(|k| k.path.ends_with(suffix))
    }

    fn value<'a>(key: &'a KeySpec, name: &str) -> Option<&'a RegValue> {
        key.values.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    #[test]
    fn plan_registers_out_of_process_verbs_without_inproc_shell_extension() {
        let keys = plan(&english(MenuSettings::default()), &targets());
        assert!(find(&keys, &format!(r"CLSID\{CLSID_SHELL_EXT}")).is_none());
        assert!(find(&keys, STAR_HANDLER).is_none());
        assert!(find(&keys, DIR_HANDLER).is_none());
        assert!(find(&keys, r"AllFilesystemObjects\shell\zap").is_some());
        // These surfaces resolve a shortcut to its target.
        assert!(!keys.iter().any(|k| {
            k.path.starts_with(&format!(r"{CLASSES}\*\"))
                || k.path.starts_with(&format!(r"{CLASSES}\Directory\shell\"))
        }));
        assert!(keys.iter().any(|k| k.path.ends_with(r"LocalServer32")));
        assert!(!keys.iter().any(|k| k.path == EXPLORER_KEY));
    }

    #[test]
    fn preview_default_submenu_has_three_actions_with_separator_and_icons() {
        let entries = preview(&english(MenuSettings::default()));
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries[0],
            PreviewEntry {
                label: "Zap".to_owned(),
                depth: 0,
                icon: true,
                submenu: true,
                separator_before: false,
            }
        );
        assert_eq!(entries[1].depth, 1);
        assert_eq!(entries[1].label, "Delete with confirmation…");
        assert!(!entries[1].separator_before);
        assert_eq!(entries[2].label, "Move to Recycle Bin");
        assert!(!entries[2].separator_before);
        assert_eq!(entries[3].label, "Delete permanently (no confirmation)");
        assert!(entries[3].separator_before);
    }

    #[test]
    fn preview_icons_can_be_turned_off() {
        let entries = preview(&english(MenuSettings {
            icons: false,
            ..MenuSettings::default()
        }));
        assert!(entries.iter().all(|e| !e.icon));
        assert_eq!(entries[0].label, "Zap");
    }

    #[test]
    fn preview_flat_layout_and_russian_labels() {
        let entries = preview(&Settings {
            language: Language::Russian,
            menu: MenuSettings {
                layout: MenuLayout::Flat,
                show_recycle: false,
                ..MenuSettings::default()
            },
            ..Settings::default()
        });
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].depth, 0);
        assert!(!entries[0].submenu);
        assert_eq!(entries[0].label, "Zap: удалить с подтверждением…");
        assert_eq!(
            entries[1].label,
            "Zap: удалить навсегда (без подтверждения)"
        );
        assert!(!entries[1].separator_before);
    }

    #[test]
    fn background_entry_only_opens_the_dialog() {
        let keys = plan(&english(MenuSettings::default()), &targets());
        let bg = find(&keys, r"Directory\Background\shell\zap").unwrap();
        assert!(value(bg, "MultiSelectModel").is_none());
        let command = find(&keys, r"Directory\Background\shell\zap\command").unwrap();
        let RegValue::Str(cmd) = value(command, "").unwrap() else {
            panic!("command must be a string");
        };
        assert!(cmd.contains("zapg.exe"), "{cmd}");
        assert!(
            !cmd.contains("zapw"),
            "background must never delete silently"
        );
        assert!(!cmd.contains("--yes"));
    }

    #[cfg(windows)]
    fn parse_windows_command_line(cmd: &str) -> Vec<String> {
        use std::ffi::c_void;
        #[link(name = "shell32")]
        extern "system" {
            fn CommandLineToArgvW(lp_cmd_line: *const u16, p_num_args: *mut i32) -> *mut *mut u16;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
        }
        let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        let mut argc: i32 = 0;
        // SAFETY: `wide` is NUL-terminated and `argc` is a valid out-pointer.
        let argv = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut argc) };
        assert!(!argv.is_null(), "CommandLineToArgvW failed for: {cmd}");
        let count = usize::try_from(argc).expect("negative argc");
        let mut args = Vec::with_capacity(count);
        // SAFETY: `argv` points to `count` NUL-terminated UTF-16 strings allocated by Windows.
        unsafe {
            for i in 0..count {
                let ptr = *argv.add(i);
                let mut len = 0;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                args.push(String::from_utf16(std::slice::from_raw_parts(ptr, len)).unwrap());
            }
            LocalFree(argv.cast::<c_void>());
        }
        args
    }

    #[test]
    fn background_command_escapes_drive_root_trailing_backslash() {
        let keys = plan(&english(MenuSettings::default()), &targets());
        let command = find(&keys, r"Directory\Background\shell\zap\command").unwrap();
        let RegValue::Str(template) = value(command, "").unwrap() else {
            panic!("command must be a string");
        };
        assert_eq!(template, r#""C:\Zap\bin\zapg.exe" "%V\.""#);

        let drive_cmd = template.replace("%V", r"C:\");
        assert_eq!(drive_cmd, r#""C:\Zap\bin\zapg.exe" "C:\\.""#);
        let dir_cmd = template.replace("%V", r"C:\dir");
        assert_eq!(dir_cmd, r#""C:\Zap\bin\zapg.exe" "C:\dir\.""#);

        #[cfg(windows)]
        for (input, expected) in [
            (r"C:\", r"C:\"),
            (r"C:\dir", r"C:\dir"),
            (r"C:\My Folder", r"C:\My Folder"),
        ] {
            let expanded = template.replace("%V", input);
            let args = parse_windows_command_line(&expanded);
            assert_eq!(args.len(), 2, "{expanded}");
            assert_eq!(args[0], r"C:\Zap\bin\zapg.exe");
            assert!(!args[1].contains('"'), "escaped quote in {}", args[1]);
            let normalized: PathBuf = Path::new(&args[1]).components().collect();
            assert_eq!(normalized, PathBuf::from(expected));
            assert_eq!(
                std::path::absolute(Path::new(&args[1])).unwrap(),
                PathBuf::from(expected)
            );
        }
    }

    #[test]
    fn shift_only_marks_background_extended_and_unregister_covers_everything() {
        let keys = plan(
            &english(MenuSettings {
                layout: MenuLayout::Flat,
                shift_only: true,
                show_recycle: false,
                ..MenuSettings::default()
            }),
            &targets(),
        );
        let bg = find(&keys, r"Directory\Background\shell\zap").unwrap();
        assert!(value(bg, "Extended").is_some());

        for key in &keys {
            if key.path == EXPLORER_KEY {
                continue;
            }
            let relative = key.path.trim_start_matches(&format!(r"{CLASSES}\"));
            assert!(
                ALL_KNOWN_KEYS.iter().any(|k| relative == *k
                    || relative
                        .strip_prefix(k)
                        .is_some_and(|tail| tail.starts_with('\\'))),
                "{relative} would leak on unregister"
            );
        }
    }

    #[test]
    fn disabled_menu_registers_and_previews_nothing() {
        let s = english(MenuSettings {
            enabled: false,
            ..MenuSettings::default()
        });
        assert!(plan(&s, &targets()).is_empty());
        assert!(preview(&s).is_empty());
    }

    #[test]
    fn only_background_skips_com_registration() {
        let keys = plan(
            &english(MenuSettings {
                show_dialog: false,
                show_recycle: false,
                show_quick_delete: false,
                show_background: true,
                ..MenuSettings::default()
            }),
            &targets(),
        );
        assert!(find(&keys, STAR_HANDLER).is_none());
        assert!(find(&keys, DIR_HANDLER).is_none());
        assert!(find(&keys, r"Directory\Background\shell\zap").is_some());
    }

    #[test]
    fn unregister_covers_clsids() {
        for expected in [
            format!(r"CLSID\{CLSID_SHELL_EXT}"),
            r"CLSID\{2A7821B3-9307-4DBB-9AF0-F2716E22B637}".to_owned(),
            r"CLSID\{B677B570-29D2-4BD8-91F6-4895E54DAAB8}".to_owned(),
            r"CLSID\{8BBF7D6E-160A-4099-B3A3-9A74277386F7}".to_owned(),
            STAR_HANDLER.to_owned(),
            DIR_HANDLER.to_owned(),
        ] {
            assert!(
                ALL_KNOWN_KEYS.contains(&expected.as_str()),
                "missing {expected} in ALL_KNOWN_KEYS"
            );
        }
    }

    #[test]
    fn background_contents_entry_is_disabled_by_default() {
        let keys = plan(&english(MenuSettings::default()), &targets());
        assert!(find(&keys, r"Directory\Background\shell\zap_contents").is_none());
        assert!(find(&keys, r"Directory\Background\shell\zap_contents\command").is_none());
    }

    #[test]
    fn background_contents_entry_opens_dialog_with_contents_only_and_cleans_up() {
        let en_keys = plan(
            &english(MenuSettings {
                show_background_contents: true,
                shift_only: true,
                icons: true,
                ..MenuSettings::default()
            }),
            &targets(),
        );
        preflight(&en_keys).unwrap();
        assert!(ALL_KNOWN_KEYS.contains(&r"Directory\Background\shell\zap_contents"));

        let item = find(&en_keys, r"Directory\Background\shell\zap_contents").unwrap();
        assert_eq!(
            value(item, "MUIVerb"),
            Some(&RegValue::Str("Zap: Empty this folder…".to_owned()))
        );
        assert_eq!(
            value(item, "Position"),
            Some(&RegValue::Str("Bottom".to_owned()))
        );
        assert_eq!(
            value(item, "Icon"),
            Some(&RegValue::Str(r#""C:\Zap\bin\zapg.exe",0"#.to_owned()))
        );
        assert_eq!(value(item, "Extended"), Some(&RegValue::Str(String::new())));
        assert!(value(item, "MultiSelectModel").is_none());

        let command = find(&en_keys, r"Directory\Background\shell\zap_contents\command").unwrap();
        let RegValue::Str(cmd) = value(command, "").unwrap() else {
            panic!("command must be a string");
        };
        assert_eq!(cmd, r#""C:\Zap\bin\zapg.exe" --contents-only "%V\.""#);
        assert!(
            !cmd.contains("zapw"),
            "background contents must never delete silently"
        );
        assert!(
            !cmd.contains("--yes"),
            "background contents must never skip confirmation"
        );

        let ru_keys = plan(
            &Settings {
                language: Language::Russian,
                menu: MenuSettings {
                    show_background_contents: true,
                    icons: false,
                    shift_only: false,
                    ..MenuSettings::default()
                },
                ..Settings::default()
            },
            &targets(),
        );
        let ru_item = find(&ru_keys, r"Directory\Background\shell\zap_contents").unwrap();
        assert_eq!(
            value(ru_item, "MUIVerb"),
            Some(&RegValue::Str(
                "Zap: очистить содержимое этой папки…".to_owned()
            ))
        );
        assert!(value(ru_item, "Icon").is_none());
        assert!(value(ru_item, "Extended").is_none());

        let disabled = plan(
            &english(MenuSettings {
                enabled: false,
                show_background_contents: true,
                ..MenuSettings::default()
            }),
            &targets(),
        );
        assert!(disabled.is_empty());
    }

    #[test]
    fn action_icons_are_distinct_for_recycle_and_permanent_delete() {
        let keys = plan(&english(MenuSettings::default()), &targets());
        let root = find(&keys, r"AllFilesystemObjects\shell\zap").unwrap();
        let dialog = find(&keys, r"zap\shell\zap-1-dialog").unwrap();
        let recycle = find(&keys, r"zap\shell\zap-2-recycle").unwrap();
        let quick = find(&keys, r"zap\shell\zap-3-delete").unwrap();

        assert_eq!(
            value(root, "Icon"),
            Some(&RegValue::Str(r#""C:\Zap\bin\zapg.exe",0"#.to_owned()))
        );
        assert_eq!(
            value(dialog, "Icon"),
            Some(&RegValue::Str(r#""C:\Zap\bin\zapg.exe",0"#.to_owned()))
        );
        assert_eq!(
            value(recycle, "Icon"),
            Some(&RegValue::Str(ICON_RECYCLE.to_owned()))
        );
        assert_eq!(
            value(quick, "Icon"),
            Some(&RegValue::Str(ICON_PERMANENT_DELETE.to_owned()))
        );
    }

    #[test]
    fn background_sweep_entry_opens_readonly_sweep_and_cleans_up() {
        let keys = plan(
            &english(MenuSettings {
                show_background_sweep: true,
                shift_only: true,
                icons: true,
                ..MenuSettings::default()
            }),
            &targets(),
        );
        preflight(&keys).unwrap();
        assert!(ALL_KNOWN_KEYS.contains(&r"Directory\Background\shell\zap_sweep"));
        assert!(ALL_KNOWN_KEYS.contains(&r"CLSID\{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F31}"));

        let item = find(&keys, r"Directory\Background\shell\zap_sweep").unwrap();
        assert_eq!(
            value(item, "MUIVerb"),
            Some(&RegValue::Str("Zap: Clean dev artifacts…".to_owned()))
        );
        assert_eq!(
            value(item, "Icon"),
            Some(&RegValue::Str(ICON_SWEEP.to_owned()))
        );
        assert_eq!(value(item, "Extended"), Some(&RegValue::Str(String::new())));
        let cmd = find(&keys, r"Directory\Background\shell\zap_sweep\command").unwrap();
        assert_eq!(
            value(cmd, ""),
            Some(&RegValue::Str(
                r#""C:\Zap\bin\zapg.exe" --sweep "%V\.""#.to_owned()
            ))
        );
    }
}
