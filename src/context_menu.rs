//! Explorer context-menu registration (per user, `HKCU\Software\Classes`).
//!
//! File and folder selections are served by the in-process COM shell extension
//! `zap_shell.dll` (`IShellExtInit` + `IContextMenu`) registered under `*` and
//! `Directory`, bypassing Windows' 100-item limit on static `SubCommands` verbs.
//! Applying settings removes every legacy and current key first so switching
//! modes or upgrading never leaves stale entries behind.
//!
//! Safety: the folder-background entry targets the folder being viewed, so
//! it only ever opens the confirmation dialog — never a silent delete.

use crate::settings::{Language, MenuLayout, Settings};
use std::path::{Path, PathBuf};

pub const CLASSES: &str = r"Software\Classes";
const BACKGROUND_SHELL: &str = r"Directory\Background\shell";
#[cfg_attr(not(windows), allow(dead_code))]
const EXPLORER_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";

pub const CLSID_SHELL_EXT: &str = "{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F30}";
const STAR_HANDLER: &str = r"*\shellex\ContextMenuHandlers\Zap";
const DIR_HANDLER: &str = r"Directory\shellex\ContextMenuHandlers\Zap";
const ALL_OBJ_HANDLER: &str = r"AllFilesystemObjects\shellex\ContextMenuHandlers\Zap";

/// Every key Zap (or its predecessor turbo-delete) may have created,
/// relative to `HKCU\Software\Classes`.
#[cfg_attr(not(windows), allow(dead_code))]
const ALL_KNOWN_KEYS: &[&str] = &[
    STAR_HANDLER,
    DIR_HANDLER,
    ALL_OBJ_HANDLER,
    r"CLSID\{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F30}",
    r"Directory\Background\shell\zap",
    r"AllFilesystemObjects\shell\zap",
    r"AllFilesystemObjects\shell\zap-1-dialog",
    r"AllFilesystemObjects\shell\zap-2-recycle",
    r"AllFilesystemObjects\shell\zap-3-delete",
    r"Directory\shell\zap",
    r"*\shell\zap",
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
}

fn labels(language: Language, layout: MenuLayout) -> Labels {
    match (language.resolve(), layout) {
        // Labels say exactly what happens: "…" = a window opens first;
        // the quick action states that nothing asks for confirmation.
        (Language::Russian, MenuLayout::Submenu) => Labels {
            dialog: "Удалить с подтверждением…",
            recycle: "Переместить в корзину",
            quick: "Быстрое удаление (без подтверждения)",
            background: "Zap: удалить текущую папку…",
        },
        (Language::Russian, MenuLayout::Flat) => Labels {
            dialog: "Zap: удалить с подтверждением…",
            recycle: "Zap: переместить в корзину",
            quick: "Zap: быстрое удаление (без подтверждения)",
            background: "Zap: удалить текущую папку…",
        },
        (_, MenuLayout::Submenu) => Labels {
            dialog: "Delete with confirmation…",
            recycle: "Move to Recycle Bin",
            quick: "Quick delete (no confirmation)",
            background: "Zap: Delete current folder…",
        },
        (_, MenuLayout::Flat) => Labels {
            dialog: "Zap: Delete with confirmation…",
            recycle: "Zap: Move to Recycle Bin",
            quick: "Zap: Quick delete (no confirmation)",
            background: "Zap: Delete current folder…",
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
        let clsid_key = format!(r"{CLASSES}\CLSID\{CLSID_SHELL_EXT}");
        keys.push(KeySpec::new(clsid_key.clone()).str("", "Zap Shell Extension"));
        keys.push(
            KeySpec::new(format!(r"{clsid_key}\InprocServer32"))
                .str("", targets.zap_shell.display().to_string())
                .str("ThreadingModel", "Apartment"),
        );
        keys.push(KeySpec::new(format!(r"{CLASSES}\{STAR_HANDLER}")).str("", CLSID_SHELL_EXT));
        keys.push(KeySpec::new(format!(r"{CLASSES}\{DIR_HANDLER}")).str("", CLSID_SHELL_EXT));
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
        keys.push(KeySpec::new(format!(r"{path}\command")).str("", format!("{zapg} \"%V\"")));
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
    const SHCNF_IDLIST: u32 = 0x0000;
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(
            w_event_id: i32,
            u_flags: u32,
            dw_item1: *const std::ffi::c_void,
            dw_item2: *const std::ffi::c_void,
        );
    }
    // SAFETY: Null pointers with SHCNE_ASSOCCHANGED | SHCNF_IDLIST are documented by Win32.
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

/// Remove all Zap menu entries, then register the ones `settings` asks for.
#[cfg(windows)]
pub fn apply(settings: &Settings, targets: &MenuTargets) -> std::io::Result<()> {
    unregister()?;
    for key in plan(settings, targets) {
        registry::write_key(&key)?;
    }
    notify_shell_assoc_changed();
    Ok(())
}

/// Remove every Zap menu entry (current and legacy layouts), and the
/// Explorer-wide multi-select limit if it still holds the value Zap set —
/// it affects every context-menu verb, not just Zap's.
#[cfg(windows)]
pub fn unregister() -> std::io::Result<()> {
    for key in ALL_KNOWN_KEYS {
        registry::delete_tree(&format!(r"{CLASSES}\{key}"))?;
    }
    registry::delete_dword_if(EXPLORER_KEY, "MultipleInvokePromptMinimum", 10_000)?;
    notify_shell_assoc_changed();
    Ok(())
}

/// Whether any Zap entry is currently registered for files/folders.
#[cfg(windows)]
pub fn is_registered() -> bool {
    [
        STAR_HANDLER,
        DIR_HANDLER,
        ALL_OBJ_HANDLER,
        r"Directory\Background\shell\zap",
        r"AllFilesystemObjects\shell\zap",
        r"AllFilesystemObjects\shell\zap-1-dialog",
        r"AllFilesystemObjects\shell\zap-2-recycle",
        r"AllFilesystemObjects\shell\zap-3-delete",
    ]
    .iter()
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
        fn RegCreateKeyExW(
            hkey: Hkey,
            sub_key: *const u16,
            reserved: u32,
            class: *const u16,
            options: u32,
            sam: u32,
            security: *const c_void,
            result: *mut Hkey,
            disposition: *mut u32,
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
        fn RegDeleteTreeW(hkey: Hkey, sub_key: *const u16) -> i32;
        fn RegCloseKey(hkey: Hkey) -> i32;
        fn RegGetValueW(
            hkey: Hkey,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            len: *mut u32,
        ) -> i32;
        fn RegDeleteKeyValueW(hkey: Hkey, sub_key: *const u16, value: *const u16) -> i32;
    }

    /// Delete a DWORD value only when it still equals `expected`, so a
    /// value the user changed afterwards is left alone.
    pub fn delete_dword_if(path: &str, name: &str, expected: u32) -> io::Result<()> {
        const RRF_RT_REG_DWORD: u32 = 0x10;
        let (path_w, name_w) = (wide(path), wide(name));
        let mut data: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        // SAFETY: valid NUL-terminated strings and a 4-byte out-buffer.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                path_w.as_ptr(),
                name_w.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                &mut data as *mut u32 as *mut c_void,
                &mut len,
            )
        };
        if status != ERROR_SUCCESS || data != expected {
            return Ok(()); // absent, another type, or changed by the user
        }
        // SAFETY: valid NUL-terminated strings.
        let status =
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, path_w.as_ptr(), name_w.as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(status, "cannot delete value in", path)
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

    pub fn write_key(spec: &KeySpec) -> io::Result<()> {
        let path = wide(&spec.path);
        let mut key: Hkey = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated path and out-pointer.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_WRITE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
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
        // SAFETY: `key` came from RegCreateKeyExW.
        unsafe {
            RegCloseKey(key);
        }
        result
    }

    pub fn delete_tree(path: &str) -> io::Result<()> {
        let path_w = wide(path);
        // SAFETY: valid NUL-terminated path.
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, path_w.as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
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
    fn plan_registers_inproc_shell_extension_and_no_static_allfilesystemobjects() {
        let keys = plan(&english(MenuSettings::default()), &targets());

        let clsid = find(&keys, &format!(r"CLSID\{CLSID_SHELL_EXT}")).unwrap();
        assert_eq!(
            value(clsid, ""),
            Some(&RegValue::Str("Zap Shell Extension".into()))
        );

        let inproc = find(&keys, &format!(r"CLSID\{CLSID_SHELL_EXT}\InprocServer32")).unwrap();
        assert_eq!(
            value(inproc, ""),
            Some(&RegValue::Str(r"C:\Zap\bin\zap_shell.dll".into()))
        );
        assert_eq!(
            value(inproc, "ThreadingModel"),
            Some(&RegValue::Str("Apartment".into()))
        );

        let star = find(&keys, STAR_HANDLER).unwrap();
        assert_eq!(
            value(star, ""),
            Some(&RegValue::Str(CLSID_SHELL_EXT.into()))
        );
        let dir = find(&keys, DIR_HANDLER).unwrap();
        assert_eq!(value(dir, ""), Some(&RegValue::Str(CLSID_SHELL_EXT.into())));

        assert!(find(&keys, r"AllFilesystemObjects\shell\zap").is_none());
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
        assert_eq!(entries[3].label, "Quick delete (no confirmation)");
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
            "Zap: быстрое удаление (без подтверждения)"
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
                ALL_KNOWN_KEYS.iter().any(|k| relative.starts_with(k)),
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
}
