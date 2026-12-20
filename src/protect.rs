use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(test)]
pub fn is_filesystem_root(path: &Path) -> io::Result<bool> {
    let metadata = std::fs::symlink_metadata(path)?;

    if metadata.file_type().is_symlink() {
        return Ok(false);
    }

    let canonical_path = std::fs::canonicalize(path)?;

    Ok(canonical_path.parent().is_none())
}

pub fn sanitize_path(path: &Path) -> io::Result<PathBuf> {
    // Preserve verbatim syntax and unpaired UTF-16 for all filesystem I/O.
    std::fs::canonicalize(path)
}

/// Comparison only; never use this spelling to open a filesystem object.
#[cfg(windows)]
fn comparison_path(path: &str) -> &str {
    path.strip_prefix(r"\\?\UNC\")
        .or_else(|| path.strip_prefix(r"\\?\"))
        .unwrap_or(path)
}

/// Metadata and canonical identity captured at the destructive API boundary.
/// Symlinks are intentionally not canonicalized: deleting a link must never
/// turn into deleting its target.
pub struct ValidatedDeleteTarget {
    pub metadata: std::fs::Metadata,
    pub canonical: Option<PathBuf>,
}

/// Validate a target immediately before a destructive operation.
///
/// All public deletion paths use this function so callers cannot accidentally
/// bypass filesystem-root and protected-path checks. Callers must still use
/// the original path for the actual unlink, preserving symlink semantics.
pub fn validate_delete_target(
    path: &Path,
    allow_dangerous: bool,
) -> io::Result<ValidatedDeleteTarget> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(ValidatedDeleteTarget {
            metadata,
            canonical: None,
        });
    }

    let canonical = sanitize_path(path)?;
    if canonical.parent().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to delete filesystem root: {}", path.display()),
        ));
    }
    if is_protected_path(&canonical) && !allow_dangerous {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to delete dangerous path without extra confirmation: {}",
                path.display()
            ),
        ));
    }

    Ok(ValidatedDeleteTarget {
        metadata,
        canonical: Some(canonical),
    })
}

/// Canonicalize a parent directory once before handle-relative child checks.
pub fn validate_parent_dir(parent: &Path, _allow_dangerous: bool) -> io::Result<PathBuf> {
    sanitize_path(parent)
}

/// Check a single child name under an already-canonicalized parent directory.
pub fn check_child(
    canonical_parent: &Path,
    name: &std::ffi::OsStr,
    allow_dangerous: bool,
) -> io::Result<()> {
    let full = canonical_parent.join(name);
    if full.parent().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to delete filesystem root: {}", full.display()),
        ));
    }
    if is_protected_path(&full) && !allow_dangerous {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to delete dangerous path without extra confirmation: {}",
                full.display()
            ),
        ));
    }
    Ok(())
}

/// Returns `true` when it is guaranteed that NO direct non-reparse child of
/// `canonical_parent` can be a filesystem root or a protected path.
/// Callers can then skip per-child `join` + `is_protected_path` checks.
#[cfg(windows)]
pub fn children_cannot_be_protected(canonical_parent: &Path) -> bool {
    #[cfg(test)]
    if TEST_PROTECTED_PREFIX.lock().unwrap().is_some() {
        return false;
    }
    children_cannot_be_protected_with(protected_config(), canonical_parent)
}

#[cfg(not(windows))]
pub fn children_cannot_be_protected(_canonical_parent: &Path) -> bool {
    false
}

#[cfg(test)]
static TEST_PROTECTED_PREFIX: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_protected_prefix(path: Option<PathBuf>) {
    *TEST_PROTECTED_PREFIX.lock().unwrap() = path;
}

/// Resolve whether a target needs the explicit dangerous-path confirmation.
/// Missing/unreadable targets are not classified here; destructive APIs still
/// return their concrete validation error when the operation starts.
pub fn is_dangerous_target(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if metadata.file_type().is_symlink() {
        return false;
    }
    sanitize_path(path).is_ok_and(|canonical| is_protected_path(&canonical))
}

#[cfg(windows)]
struct ProtectedConfig {
    /// Prefixes (lower-cased once at init) that are fully protected: any
    /// path equal to or beneath one of these is refused.
    prefixes: Vec<String>,
    /// Index inside `prefixes` of the `<SystemDrive>\Users` entry. The Users
    /// branch has special-case logic that allows deep user content while
    /// still protecting well-known profile subdirs.
    users_index: usize,
    /// Folders protected themselves (their contents stay deletable): the
    /// current profile and its well-known folders wherever they really
    /// live — a profile outside `<SystemDrive>\Users`, Documents redirected
    /// to another drive, OneDrive.
    exact: Vec<String>,
}

#[cfg(windows)]
const PROTECTED_USER_SUBDIRS: &[&str] = &[
    "appdata",
    r"appdata\local",
    r"appdata\local\temp",
    r"appdata\roaming",
    r"appdata\locallow",
    "desktop",
    "documents",
    "downloads",
    "pictures",
    "music",
    "videos",
    "onedrive",
    "saved games",
    "favorites",
    "links",
    "contacts",
    "searches",
    ".ssh",
];

/// `{profile}`, `{profile}\<each PROTECTED_USER_SUBDIRS>` and the extra
/// folders, for [`ProtectedConfig::exact`].
#[cfg(windows)]
fn exact_entries(profile: Option<&str>, extra: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut exact: Vec<String> = Vec::new();
    if let Some(profile) = profile.filter(|p| !p.is_empty()) {
        let profile = profile.trim_end_matches('\\');
        exact.push(profile.to_string());
        for sub in PROTECTED_USER_SUBDIRS {
            exact.push(format!(r"{profile}\{sub}"));
        }
    }
    exact.extend(extra.into_iter().filter(|p| !p.is_empty()));
    exact.sort();
    exact.dedup();
    exact
}

#[cfg(windows)]
mod known_folders {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct Guid(u32, u16, u16, [u8; 8]);

    pub const DESKTOP: Guid = Guid(
        0xB4BFCC3A,
        0xDB2C,
        0x424C,
        [0xB0, 0x29, 0x7F, 0xE9, 0x9A, 0x87, 0xC6, 0x41],
    );
    pub const DOCUMENTS: Guid = Guid(
        0xFDD39AD0,
        0x238F,
        0x46AF,
        [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7],
    );
    pub const DOWNLOADS: Guid = Guid(
        0x374DE290,
        0x123F,
        0x4565,
        [0x91, 0x64, 0x39, 0xC4, 0x92, 0x5E, 0x46, 0x7B],
    );
    pub const PICTURES: Guid = Guid(
        0x33E28130,
        0x4E1E,
        0x4676,
        [0x83, 0x5A, 0x98, 0x39, 0x5C, 0x3B, 0xC3, 0xBB],
    );
    pub const MUSIC: Guid = Guid(
        0x4BD8D571,
        0x6D19,
        0x48D3,
        [0xBE, 0x97, 0x42, 0x22, 0x20, 0x08, 0x0E, 0x43],
    );
    pub const VIDEOS: Guid = Guid(
        0x18989B1D,
        0x99B5,
        0x455B,
        [0x84, 0x1C, 0xAB, 0x7C, 0x74, 0xE4, 0xDD, 0xFC],
    );
    pub const ROAMING_APP_DATA: Guid = Guid(
        0x3EB685DB,
        0x65F9,
        0x4CF6,
        [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D],
    );
    pub const LOCAL_APP_DATA: Guid = Guid(
        0xF1B32785,
        0x6FBA,
        0x4FCF,
        [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91],
    );
    pub const ONEDRIVE: Guid = Guid(
        0xA52BBA46,
        0xE9E1,
        0x435F,
        [0xB3, 0xD9, 0x28, 0xDA, 0xA6, 0x48, 0xC0, 0xF6],
    );
    pub const SAVED_GAMES: Guid = Guid(
        0x4C5C32FF,
        0xBB9D,
        0x43B0,
        [0xB5, 0xB4, 0x2D, 0x72, 0xE5, 0x4E, 0xAA, 0xA4],
    );
    pub const FAVORITES: Guid = Guid(
        0x1777F761,
        0x68AD,
        0x4D8A,
        [0x87, 0xBD, 0x30, 0xB7, 0x59, 0xFA, 0x33, 0xDD],
    );

    pub const ALL: [&Guid; 11] = [
        &DESKTOP,
        &DOCUMENTS,
        &DOWNLOADS,
        &PICTURES,
        &MUSIC,
        &VIDEOS,
        &ROAMING_APP_DATA,
        &LOCAL_APP_DATA,
        &ONEDRIVE,
        &SAVED_GAMES,
        &FAVORITES,
    ];

    struct ShellKnownFolderApi {
        sh_get_known_folder_path: unsafe extern "system" fn(
            id: *const Guid,
            flags: u32,
            token: *mut c_void,
            path: *mut *mut u16,
        ) -> i32,
        co_task_mem_free: unsafe extern "system" fn(pv: *mut c_void),
    }

    fn api() -> Option<&'static ShellKnownFolderApi> {
        use std::sync::OnceLock;
        static API: OnceLock<Option<ShellKnownFolderApi>> = OnceLock::new();
        API.get_or_init(|| {
            const SHELL32: &[u16] = &[
                b's' as u16,
                b'h' as u16,
                b'e' as u16,
                b'l' as u16,
                b'l' as u16,
                b'3' as u16,
                b'2' as u16,
                b'.' as u16,
                b'd' as u16,
                b'l' as u16,
                b'l' as u16,
                0,
            ];
            const OLE32: &[u16] = &[
                b'o' as u16,
                b'l' as u16,
                b'e' as u16,
                b'3' as u16,
                b'2' as u16,
                b'.' as u16,
                b'd' as u16,
                b'l' as u16,
                b'l' as u16,
                0,
            ];
            let shell32 = crate::winapi::load_dll(SHELL32)?;
            let ole32 = crate::winapi::load_dll(OLE32)?;
            let p_get = shell32.proc(b"SHGetKnownFolderPath\0")?;
            let p_free = ole32.proc(b"CoTaskMemFree\0")?;
            // SAFETY: function pointer signatures match Windows SDK definitions.
            unsafe {
                Some(ShellKnownFolderApi {
                    sh_get_known_folder_path: std::mem::transmute::<
                        *const c_void,
                        unsafe extern "system" fn(
                            *const Guid,
                            u32,
                            *mut c_void,
                            *mut *mut u16,
                        ) -> i32,
                    >(p_get),
                    co_task_mem_free: std::mem::transmute::<
                        *const c_void,
                        unsafe extern "system" fn(*mut c_void),
                    >(p_free),
                })
            }
        })
        .as_ref()
    }

    /// Current location of a known folder, or `None` if it has none.
    pub fn path(id: &Guid) -> Option<String> {
        let api = api()?;
        let mut raw: *mut u16 = std::ptr::null_mut();
        // SAFETY: valid GUID and out-pointer; no access token (current user).
        let hr = unsafe { (api.sh_get_known_folder_path)(id, 0, std::ptr::null_mut(), &mut raw) };
        let result = (hr >= 0 && !raw.is_null()).then(|| {
            // SAFETY: on success `raw` is a NUL-terminated UTF-16 string.
            unsafe {
                let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(raw, len))
            }
        });
        // SAFETY: the buffer must be freed whatever the result; null is fine.
        unsafe { (api.co_task_mem_free)(raw as *mut c_void) };
        result
    }
}

/// Read redirected/known user folders directly from the registry
/// (`HKCU\...\User Shell Folders`) using `advapi32.dll` + `kernel32.dll` so
/// normal deletions never trigger delay-loaded `shell32.dll`/`ole32.dll`.
#[cfg(windows)]
fn registry_user_shell_folders() -> Option<Vec<String>> {
    use std::ffi::c_void;

    type Hkey = *mut c_void;
    const HKEY_CURRENT_USER: Hkey = -2_147_483_647isize as Hkey;
    const KEY_READ: u32 = 0x0002_0019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_MORE_DATA: i32 = 234;
    const ERROR_NO_MORE_ITEMS: i32 = 259;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: Hkey,
            sub_key: *const u16,
            options: u32,
            sam_desired: u32,
            result: *mut Hkey,
        ) -> i32;
        fn RegEnumValueW(
            hkey: Hkey,
            index: u32,
            value_name: *mut u16,
            value_name_len: *mut u32,
            reserved: *const u32,
            value_type: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: Hkey) -> i32;
    }
    extern "system" {
        fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, size: u32) -> u32;
    }

    let subkey: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut hkey: Hkey = std::ptr::null_mut();
    // SAFETY: `subkey` is NUL-terminated and outlives the call.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) }
        != ERROR_SUCCESS
    {
        return None;
    }

    let mut folders = Vec::new();
    // Registry value names are limited by Windows to 16,383 UTF-16 units,
    // but callers can still feed us malformed or adversarial data. Keep the
    // buffers bounded and grow them when RegEnumValueW reports a larger value.
    // The old fixed name buffer retried ERROR_MORE_DATA forever for a long
    // value name because only the data buffer was resized.
    const MAX_VALUE_NAME_UNITS: usize = 16 * 1024;
    const MAX_VALUE_DATA_BYTES: usize = 1024 * 1024;
    let mut name_buf = vec![0u16; 260];
    let mut data_buf = vec![0u8; 1024];
    let mut index = 0u32;

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut value_type = 0u32;
        // SAFETY: buffers are valid and their capacities are passed via *_len.
        let status = unsafe {
            RegEnumValueW(
                hkey,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null(),
                &mut value_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_MORE_DATA {
            // `name_len` and `data_len` contain the required capacities for
            // the failed call. Resize whichever buffer is short, then retry
            // the same index. If the registry contains an unreasonable
            // value, skip it instead of spinning or allocating without bound.
            let required_name = (name_len as usize).saturating_add(1);
            let required_data = data_len as usize;
            if required_name > MAX_VALUE_NAME_UNITS || required_data > MAX_VALUE_DATA_BYTES {
                index = index.saturating_add(1);
                continue;
            }
            if required_name > name_buf.len() {
                name_buf.resize(required_name, 0);
            }
            if required_data > data_buf.len() {
                data_buf.resize(required_data, 0);
            }
            continue;
        }
        index += 1;
        if status != ERROR_SUCCESS || (value_type != REG_SZ && value_type != REG_EXPAND_SZ) {
            continue;
        }
        let u16_len = (data_len as usize) / 2;
        let mut wide: Vec<u16> = data_buf[..u16_len * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        while wide.last() == Some(&0) {
            wide.pop();
        }
        if wide.is_empty() {
            continue;
        }
        if value_type == REG_EXPAND_SZ {
            wide.push(0);
            let mut expanded = [0u16; 520];
            // SAFETY: `wide` is NUL-terminated; `expanded` has capacity 520.
            let needed = unsafe {
                ExpandEnvironmentStringsW(
                    wide.as_ptr(),
                    expanded.as_mut_ptr(),
                    expanded.len() as u32,
                )
            };
            if needed > 0 && (needed as usize) <= expanded.len() {
                let len = (needed as usize).saturating_sub(1);
                let s = String::from_utf16_lossy(&expanded[..len]);
                if !s.is_empty() {
                    folders.push(s);
                }
                continue;
            }
            if needed > expanded.len() as u32 {
                let mut big = vec![0u16; needed as usize];
                let n2 =
                    unsafe { ExpandEnvironmentStringsW(wide.as_ptr(), big.as_mut_ptr(), needed) };
                if n2 > 0 && n2 <= needed {
                    let s = String::from_utf16_lossy(&big[..(n2 as usize).saturating_sub(1)]);
                    if !s.is_empty() {
                        folders.push(s);
                    }
                }
                continue;
            }
        }
        let s = String::from_utf16_lossy(&wide);
        if !s.is_empty() {
            folders.push(s);
        }
    }

    // SAFETY: `hkey` was opened by RegOpenKeyExW and is closed once.
    unsafe { RegCloseKey(hkey) };
    Some(folders)
}

#[cfg(windows)]
fn protected_config() -> &'static ProtectedConfig {
    use std::sync::OnceLock;
    static CACHE: OnceLock<ProtectedConfig> = OnceLock::new();
    CACHE.get_or_init(|| {
        use std::env;

        let system_root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let program_files =
            env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        let program_files_x86 =
            env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".to_string());
        let program_data =
            env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
        let system_drive = env::var("SystemDrive").unwrap_or_else(|_| r"C:".to_string());

        let users_dir = format!(r"{}\Users", system_drive);
        let svi_dir = format!(r"{}\System Volume Information", system_drive);
        let recovery_dir = format!(r"{}\Recovery", system_drive);

        // Users sits at index 4 — keep this in sync with the array below.
        let raw = [
            system_root,
            program_files,
            program_files_x86,
            program_data,
            users_dir,
            svi_dir,
            recovery_dir,
        ];
        let users_index = 4;
        let prefixes: Vec<String> = raw.iter().map(|s| s.to_lowercase()).collect();

        let profile = env::var("USERPROFILE").ok();
        let known: Vec<String> = match registry_user_shell_folders() {
            Some(list) => list,
            None => known_folders::ALL
                .iter()
                .filter_map(|id| known_folders::path(id))
                .collect(),
        };
        let extra = known.into_iter().chain(
            ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"]
                .iter()
                .filter_map(|var| env::var(var).ok()),
        );
        ProtectedConfig {
            prefixes,
            users_index,
            exact: exact_entries(profile.as_deref(), extra),
        }
    })
}

/// ASCII-only case-insensitive byte comparison. Sufficient for Windows path
/// prefixes (drive letters, system folder names, well-known profile subdirs
/// are all ASCII). Avoids the per-call `String` allocations that
/// `str::to_lowercase()` requires for Unicode-correct folding.
#[cfg(windows)]
#[inline]
fn ascii_ci_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.eq_ignore_ascii_case(b)
}

#[cfg(windows)]
#[inline]
fn ascii_ci_starts_with(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

#[cfg(windows)]
fn ordinal_eq(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CompareStringOrdinal(
            a: *const u16,
            na: i32,
            b: *const u16,
            nb: i32,
            ignore_case: i32,
        ) -> i32;
    }
    let a: Vec<_> = a.encode_utf16().collect();
    let b: Vec<_> = b.encode_utf16().collect();
    // SAFETY: lengths count UTF-16 units in the live buffers. CSTR_EQUAL = 2.
    unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) == 2 }
}

#[cfg(windows)]
fn parts(path: &str) -> impl Iterator<Item = &str> {
    comparison_path(path)
        .split(['\\', '/'])
        .filter(|s| !s.is_empty())
}

#[cfg(windows)]
fn components_match(prefix: &str, full: &str, strict_prefix: bool) -> bool {
    let mut rest = parts(full);
    for part in parts(prefix) {
        if !rest.next().is_some_and(|other| ordinal_eq(part, other)) {
            return false;
        }
    }
    rest.next().is_some() == strict_prefix
}

#[cfg(windows)]
fn children_cannot_be_protected_with(cfg: &ProtectedConfig, canonical_parent: &Path) -> bool {
    if canonical_parent.as_os_str().is_empty() {
        return false;
    }
    let Some(parent) = canonical_parent.to_str() else {
        return false;
    };
    let parent = comparison_path(parent).trim_end_matches('\\');
    if parent.is_empty()
        || cfg
            .exact
            .iter()
            .any(|folder| components_match(parent, folder, true))
    {
        return false;
    }
    let pb_parent = parent.as_bytes();

    for (i, prefix) in cfg.prefixes.iter().enumerate() {
        let pb = prefix.as_bytes();
        let parent_is_prefix_of_pb = pb.len() > pb_parent.len()
            && ascii_ci_starts_with(pb, pb_parent)
            && pb[pb_parent.len()] == b'\\';
        if parent_is_prefix_of_pb {
            return false;
        }
        let parent_eq_pb = ascii_ci_eq(pb_parent, pb);
        let parent_under_pb = pb_parent.len() > pb.len()
            && ascii_ci_starts_with(pb_parent, pb)
            && pb_parent[pb.len()] == b'\\';

        if !parent_eq_pb && !parent_under_pb {
            continue;
        }

        if i == cfg.users_index {
            if parent_eq_pb {
                return false; // child is Users\<name>
            }
            let rest = &pb_parent[pb.len() + 1..];
            let mut comps = rest.split(|&b| b == b'\\').filter(|s| !s.is_empty());
            if comps.next().is_none() {
                return false;
            }
            let Some(first_rel) = comps.next() else {
                return false; // Users\<name>: child is Users\<name>\<subdir>
            };
            let start = first_rel.as_ptr() as usize - rest.as_ptr() as usize;
            let user_rel = &rest[start..];
            if PROTECTED_USER_SUBDIRS
                .iter()
                .any(|dir| components_match(std::str::from_utf8(user_rel).unwrap(), dir, true))
            {
                return false;
            }
            continue;
        }

        return false;
    }

    true
}

#[cfg(windows)]
pub fn is_protected_path(path: &Path) -> bool {
    #[cfg(test)]
    if let Some(ref prefix) = *TEST_PROTECTED_PREFIX.lock().unwrap() {
        let p = path.to_string_lossy();
        let pref = prefix.to_string_lossy();
        if ascii_ci_eq(p.as_bytes(), pref.as_bytes())
            || (p.len() > pref.len()
                && ascii_ci_starts_with(p.as_bytes(), pref.as_bytes())
                && p.as_bytes()[pref.len()] == b'\\')
        {
            return true;
        }
    }
    is_protected_with(protected_config(), path)
}

#[cfg(windows)]
fn is_protected_with(cfg: &ProtectedConfig, path: &Path) -> bool {
    let path_str = path.to_string_lossy();
    let path_bytes = comparison_path(&path_str).as_bytes();

    if cfg
        .exact
        .iter()
        .any(|folder| components_match(&path_str, folder, false))
    {
        return true;
    }

    for (i, prefix) in cfg.prefixes.iter().enumerate() {
        let pb = prefix.as_bytes();
        let exact = ascii_ci_eq(path_bytes, pb);
        let with_sep = path_bytes.len() > pb.len()
            && ascii_ci_starts_with(path_bytes, pb)
            && path_bytes[pb.len()] == b'\\';

        if !exact && !with_sep {
            continue;
        }

        if i == cfg.users_index {
            // Special case: <SystemDrive>\Users
            //   Users itself or Users\<name>           -> protected (depth ≤ 1)
            //   Users\<name>\<well-known-subdir>       -> protected
            //   Users\<name>\<well-known-subdir>\…     -> allowed
            //   Users\<name>\<other>                   -> allowed (deep content)
            if exact {
                return true;
            }
            let rest = &path_bytes[pb.len() + 1..];
            // Skip the first component (the user name); `user_rel` is the
            // remainder relative to the user's profile folder.
            let mut comps = rest.split(|&b| b == b'\\').filter(|s| !s.is_empty());
            if comps.next().is_none() {
                return true; // "Users\" with only empty components
            }
            let Some(first_rel) = comps.next() else {
                return true; // Users\<name> (depth 1)
            };
            // Rebuild the relative slice without allocating: it starts at
            // `first_rel` and runs to the end of `rest`.
            let start = first_rel.as_ptr() as usize - rest.as_ptr() as usize;
            let user_rel = &rest[start..];
            if PROTECTED_USER_SUBDIRS
                .iter()
                .any(|dir| components_match(std::str::from_utf8(user_rel).unwrap(), dir, false))
            {
                return true;
            }
            continue;
        }

        return true;
    }

    false
}

#[cfg(not(windows))]
pub fn is_protected_path(path: &Path) -> bool {
    #[cfg(test)]
    if let Some(ref prefix) = *TEST_PROTECTED_PREFIX.lock().unwrap() {
        if path.starts_with(prefix) {
            return true;
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    is_protected_unix(path, home.as_deref())
}

/// Unix system trees: protected together with everything inside them.
const UNIX_PROTECTED_TREES: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/proc",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/System",
    "/private/etc",
];

/// Unix folders protected themselves; their contents stay deletable.
const UNIX_PROTECTED_FOLDERS: &[&str] = &[
    "/home",
    "/root",
    "/opt",
    "/srv",
    "/mnt",
    "/media",
    "/tmp",
    "/var",
    "/var/lib",
    "/var/log",
    "/var/tmp",
    "/Users",
    "/Library",
    "/Applications",
    "/Volumes",
    "/private",
    "/private/tmp",
    "/private/var",
];

/// Folders of the user's home protected themselves.
const UNIX_HOME_FOLDERS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Movies",
    "Public",
    "Templates",
    ".ssh",
    ".gnupg",
    ".config",
    ".local",
    ".local/share",
    "Library",
];

/// Pure core of the Unix check (`path` is canonical). Compiled on every
/// platform so its tests run everywhere; only non-Windows builds call it.
#[cfg_attr(windows, allow(dead_code))]
fn is_protected_unix(path: &Path, home: Option<&Path>) -> bool {
    if UNIX_PROTECTED_TREES
        .iter()
        .any(|tree| path.starts_with(tree))
    {
        return true;
    }
    if UNIX_PROTECTED_FOLDERS
        .iter()
        .any(|dir| path == Path::new(dir))
    {
        return true;
    }
    home.filter(|home| home.parent().is_some())
        .is_some_and(|home| {
            path == home || UNIX_HOME_FOLDERS.iter().any(|dir| path == home.join(dir))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn create_test_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = std::env::temp_dir().join(format!("zap-protect-test-{}", id));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        temp
    }

    #[test]
    #[cfg(windows)] // exercises Windows drive paths; is_protected_path is a no-op elsewhere
    fn test_is_filesystem_root_detects_root() {
        let root = Path::new("C:\\");
        assert!(is_filesystem_root(root).unwrap());
    }

    #[test]
    fn test_is_filesystem_root_non_root() {
        let temp = create_test_dir();
        assert!(!is_filesystem_root(&temp).unwrap());
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_is_filesystem_root_symlink_not_root() {
        let temp = create_test_dir();
        let target = temp.join("target");
        fs::create_dir(&target).unwrap();

        let link = temp.join("link");
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&target, &link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(!is_filesystem_root(&link).unwrap());
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    #[cfg(windows)]
    fn native_parent_preserves_utf16() {
        use std::os::windows::ffi::OsStringExt;
        let temp = create_test_dir();
        let parent = temp.join(std::ffi::OsString::from_wide(&[0xd800]));
        std::fs::create_dir(&parent).unwrap();
        let native = validate_parent_dir(&parent, false).unwrap();
        assert_eq!(native, std::fs::canonicalize(&parent).unwrap());
        assert!(native.to_str().is_none());
        crate::winapi::DirHandle::open(&native).unwrap();
        std::fs::remove_dir(&parent).unwrap();
        std::fs::remove_dir(temp).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn redirected_unicode_protection() {
        let cfg = ProtectedConfig {
            prefixes: vec![],
            users_index: 0,
            exact: exact_entries(
                None,
                [
                    r"E:\Данные\Документы".into(),
                    r"\\server\share\École".into(),
                ],
            ),
        };
        for folder in [r"\\?\E:\ДАННЫЕ\документы", r"\\?\UNC\SERVER\share\école"] {
            let folder = Path::new(folder);
            assert!(is_protected_with(&cfg, folder));
            assert!(!children_cannot_be_protected_with(
                &cfg,
                folder.parent().unwrap()
            ));
            assert!(!is_protected_with(&cfg, &folder.join("content")));
        }
    }

    #[test]
    #[cfg(windows)]
    fn test_network_share_root_is_filesystem_root() {
        assert!(Path::new(r"\\?\UNC\server\share\").parent().is_none());
        let share = Path::new(r"\\localhost\C$\");
        if share.exists() {
            let err = validate_delete_target(share, true)
                .err()
                .expect("must refuse");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn test_sanitize_path_resolves_canonical() {
        let temp = create_test_dir();
        let canonical = sanitize_path(&temp).unwrap();
        assert!(canonical.is_absolute());
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    #[cfg(windows)] // exercises Windows drive paths; is_protected_path is a no-op elsewhere
    fn test_is_protected_path_windows_dirs() {
        assert!(is_protected_path(Path::new(r"C:\Windows")));
        assert!(is_protected_path(Path::new(r"C:\Program Files")));
        assert!(is_protected_path(Path::new(r"C:\ProgramData")));
    }

    #[test]
    #[cfg(windows)] // exercises Windows drive paths; is_protected_path is a no-op elsewhere
    fn test_is_protected_path_blocks_user_profile_dirs() {
        assert!(is_protected_path(Path::new(r"C:\Users\test\AppData")));
        assert!(is_protected_path(Path::new(r"C:\Users\test\AppData\Local")));
        assert!(is_protected_path(Path::new(
            r"C:\Users\test\AppData\Local\Temp"
        )));
        assert!(is_protected_path(Path::new(
            r"C:\Users\test\AppData\Roaming"
        )));
        assert!(is_protected_path(Path::new(
            r"C:\Users\test\AppData\LocalLow"
        )));
        assert!(is_protected_path(Path::new(r"C:\Users\test\Desktop")));
        assert!(is_protected_path(Path::new(r"C:\Users\test\Documents")));
        assert!(is_protected_path(Path::new(r"C:\Users\test\Downloads")));
        assert!(is_protected_path(Path::new(r"C:\Users\test\Pictures")));
        assert!(is_protected_path(Path::new(r"C:\Users\test\Music")));
        assert!(is_protected_path(Path::new(r"C:\Users\test\Videos")));
    }

    #[test]
    fn test_is_protected_path_allows_inside_temp() {
        assert!(!is_protected_path(Path::new(
            r"C:\Users\test\AppData\Local\Temp\somefolder"
        )));
        assert!(!is_protected_path(Path::new(
            r"C:\Users\test\AppData\Local\Temp\a\b\c"
        )));
    }

    #[test]
    fn test_is_protected_path_allows_deep_user_content() {
        assert!(!is_protected_path(Path::new(
            r"C:\Users\test\Documents\myproject"
        )));
        assert!(!is_protected_path(Path::new(
            r"C:\Users\test\Desktop\folder"
        )));
        assert!(!is_protected_path(Path::new(
            r"C:\Users\test\AppData\Roaming\SomeApp"
        )));
        assert!(!is_protected_path(Path::new(
            r"C:\Users\test\somecustomdir"
        )));
    }

    #[test]
    #[cfg(windows)]
    fn test_is_protected_path_blocks_more_profile_folders() {
        for sub in ["OneDrive", "Saved Games", "Favorites", "Links", ".ssh"] {
            let path = format!(r"C:\Users\test\{sub}");
            assert!(is_protected_path(Path::new(&path)), "{path}");
        }
        assert!(!is_protected_path(Path::new(
            r"C:\Users\test\OneDrive\old-project"
        )));
    }

    #[test]
    #[cfg(windows)]
    fn test_relocated_profile_and_redirected_folders_are_protected() {
        // A profile outside <SystemDrive>\Users and a Documents folder
        // redirected to another drive must be protected themselves, while
        // their contents stay deletable.
        let cfg = ProtectedConfig {
            prefixes: vec![r"c:\windows".into(), r"c:\users".into()],
            users_index: 1,
            exact: exact_entries(Some(r"D:\Profiles\Bob"), [r"E:\Docs".to_string()]),
        };
        assert!(is_protected_with(&cfg, Path::new(r"D:\Profiles\Bob")));
        assert!(is_protected_with(
            &cfg,
            Path::new(r"d:\profiles\bob\Desktop")
        ));
        assert!(is_protected_with(
            &cfg,
            Path::new(r"D:\Profiles\Bob\AppData\Local")
        ));
        assert!(is_protected_with(&cfg, Path::new(r"E:\Docs")));
        assert!(!is_protected_with(&cfg, Path::new(r"E:\Docs\project")));
        assert!(!is_protected_with(&cfg, Path::new(r"D:\Profiles\Bob\code")));
        assert!(!is_protected_with(&cfg, Path::new(r"D:\Profiles")));
    }

    #[test]
    #[cfg(windows)]
    fn test_known_folders_of_current_user_are_protected() {
        let documents = known_folders::path(&known_folders::DOCUMENTS).expect("Documents");
        assert!(is_protected_path(Path::new(&documents)), "{documents}");
    }

    #[test]
    #[cfg(windows)]
    fn test_registry_user_shell_folders_finds_known_folders() {
        let folders = registry_user_shell_folders().expect("User Shell Folders registry key");
        assert!(!folders.is_empty());
        let documents = known_folders::path(&known_folders::DOCUMENTS).expect("Documents");
        assert!(
            folders.iter().any(|f| f.eq_ignore_ascii_case(&documents)),
            "Documents ({documents}) not found in {folders:?}"
        );
    }

    #[test]
    fn test_unix_protection_rules() {
        let home = Some(Path::new("/home/bob"));
        let protected = |p: &str| is_protected_unix(Path::new(p), home);
        // System trees, including their contents.
        assert!(protected("/usr"));
        assert!(protected("/usr/lib/libc.so.6"));
        assert!(protected("/etc/passwd"));
        assert!(protected("/boot"));
        // Folders protected themselves, contents deletable.
        assert!(protected("/home"));
        assert!(protected("/var"));
        assert!(protected("/tmp"));
        assert!(!protected("/tmp/build-cache"));
        assert!(!protected("/var/cache/apt/archives"));
        // The user's home and its well-known folders.
        assert!(protected("/home/bob"));
        assert!(protected("/home/bob/Documents"));
        assert!(protected("/home/bob/.ssh"));
        assert!(protected("/home/bob/.local/share"));
        assert!(!protected("/home/bob/Documents/old-project"));
        assert!(!protected("/home/bob/code/node_modules"));
        // Component-wise, not textual: /usrdata is not /usr.
        assert!(!protected("/usrdata"));
        // A HOME of "/" protects nothing extra.
        assert!(!is_protected_unix(Path::new("/data"), Some(Path::new("/"))));
    }

    #[test]
    #[cfg(windows)] // exercises Windows drive paths; is_protected_path is a no-op elsewhere
    fn test_is_protected_path_blocks_users_root() {
        assert!(is_protected_path(Path::new(r"C:\Users")));
    }

    #[test]
    fn test_is_protected_path_allows_non_system_dir() {
        let temp = create_test_dir();
        assert!(!is_protected_path(&temp));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    #[cfg(windows)] // exercises Windows drive paths; is_protected_path is a no-op elsewhere
    fn test_delete_path_refuses_protected_path() {
        let canonical = PathBuf::from(r"C:\Windows");
        assert!(is_protected_path(&canonical));
    }

    #[test]
    #[cfg(windows)]
    fn test_children_cannot_be_protected() {
        let cfg = ProtectedConfig {
            prefixes: vec![
                r"c:\windows".into(),
                r"c:\program files".into(),
                r"c:\users".into(),
            ],
            users_index: 2,
            exact: exact_entries(Some(r"C:\Users\test"), [r"E:\Docs".to_string()]),
        };
        assert!(!children_cannot_be_protected_with(&cfg, Path::new(r"C:\")));
        assert!(!children_cannot_be_protected_with(
            &cfg,
            Path::new(r"C:\Windows")
        ));
        assert!(!children_cannot_be_protected_with(
            &cfg,
            Path::new(r"C:\Users")
        ));
        assert!(!children_cannot_be_protected_with(
            &cfg,
            Path::new(r"C:\Users\test")
        ));
        assert!(!children_cannot_be_protected_with(
            &cfg,
            Path::new(r"C:\Users\test\AppData")
        ));
        assert!(!children_cannot_be_protected_with(
            &cfg,
            Path::new(r"C:\Users\test\AppData\Local")
        ));
        assert!(children_cannot_be_protected_with(
            &cfg,
            Path::new(r"C:\Users\test\AppData\Local\Temp")
        ));
        assert!(children_cannot_be_protected_with(
            &cfg,
            Path::new(r"C:\Users\test\Documents")
        ));
        assert!(children_cannot_be_protected_with(
            &cfg,
            Path::new(r"D:\work\tmp")
        ));
        assert!(!children_cannot_be_protected_with(&cfg, Path::new(r"E:\")));
        assert!(children_cannot_be_protected_with(
            &cfg,
            Path::new(r"E:\Docs")
        ));
    }
}
