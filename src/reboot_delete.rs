//! Locked-file recovery helpers: Watch & Retry (`LockWatchHandle`) and
//! Schedule Delete on Reboot (`MOVEFILE_DELAY_UNTIL_REBOOT`).
//!
//! * **Schedule Delete on Reboot**: validates targets against protected/root
//!   paths and symlinks/reparse points, queues Windows
//!   `MOVEFILE_DELAY_UNTIL_REBOOT` deletion, and tracks Zap-scheduled entries
//!   in `%LOCALAPPDATA%\zap\reboot_pending.json` so they can be listed or
//!   cancelled later.
//! * **Watch & Retry**: polls remaining locked paths on a low-frequency
//!   background thread using non-following `CreateFileW` delete-access probes
//!   and notifies the caller as paths become unlocked.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::instant_vacate::{is_reparse_or_symlink, now_unix_secs, write_json_atomic};

static REBOOT_REGISTRY_MUTEX: Mutex<()> = Mutex::new(());

/// A path scheduled by Zap for deletion on the next OS reboot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRebootEntry {
    pub path: PathBuf,
    pub scheduled_at_unix: u64,
}

/// Default location of the pending-reboot tracking registry
/// (`%LOCALAPPDATA%\zap\reboot_pending.json` on Windows).
fn default_reboot_registry_path() -> PathBuf {
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("zap").join("reboot_pending.json");
    }
    if let Some(base) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(base).join("zap").join("reboot_pending.json");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("zap")
            .join("reboot_pending.json");
    }
    std::env::temp_dir().join("zap").join("reboot_pending.json")
}

fn normalize_path_key(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = abs.to_string_lossy();
    #[cfg(windows)]
    {
        let stripped = raw
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
            .unwrap_or_else(|| raw.into_owned());
        stripped
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }
    #[cfg(not(windows))]
    {
        let trimmed = raw.trim_end_matches('/');
        if trimmed.is_empty() {
            "/".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

fn load_reboot_registry_unlocked(registry_path: &Path) -> Vec<PendingRebootEntry> {
    let Ok(bytes) = fs::read(registry_path) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Record a path in an explicit reboot tracking registry file.
pub fn record_reboot_entry_in(path: &Path, registry_path: &Path) -> io::Result<PendingRebootEntry> {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let entry = PendingRebootEntry {
        path: abs,
        scheduled_at_unix: now_unix_secs(),
    };
    record_reboot_entries_in(std::slice::from_ref(&entry), registry_path)?;
    Ok(entry)
}

fn record_reboot_entries_in(
    new_entries: &[PendingRebootEntry],
    registry_path: &Path,
) -> io::Result<()> {
    if new_entries.is_empty() {
        return Ok(());
    }
    let _guard = REBOOT_REGISTRY_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut entries = load_reboot_registry_unlocked(registry_path);
    for entry in new_entries {
        let key = normalize_path_key(&entry.path);
        entries.retain(|existing| normalize_path_key(&existing.path) != key);
        entries.push(entry.clone());
    }
    write_json_atomic(registry_path, &entries)
}

fn validate_reboot_target(path: &Path) -> io::Result<PathBuf> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse_or_symlink(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to schedule symlink or reparse point for reboot deletion: {}",
                path.display()
            ),
        ));
    }

    let validated = crate::protect::validate_delete_target(path, false)?;
    let canonical = validated.canonical.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to schedule symlink or reparse point for reboot deletion: {}",
                path.display()
            ),
        )
    })?;

    if canonical.parent().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to schedule filesystem root for reboot deletion: {}",
                path.display()
            ),
        ));
    }

    Ok(std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// Schedule each path for deletion on the next OS reboot via Windows
/// `MoveFileExW(..., MOVEFILE_DELAY_UNTIL_REBOOT)` and record successfully
/// scheduled paths in `%LOCALAPPDATA%\zap\reboot_pending.json`.
///
/// Protected paths, filesystem roots, and symlinks/reparse points are always
/// refused. On non-Windows platforms, valid targets return
/// `io::ErrorKind::Unsupported`.
pub fn schedule_delete_on_reboot(paths: &[PathBuf]) -> Vec<(PathBuf, io::Result<()>)> {
    let registry_path = default_reboot_registry_path();
    schedule_delete_on_reboot_in(paths, &registry_path)
}

/// Deterministic variant of [`schedule_delete_on_reboot`] that records entries
/// in `registry_path` instead of `%LOCALAPPDATA%\zap\reboot_pending.json`.
pub fn schedule_delete_on_reboot_in(
    paths: &[PathBuf],
    registry_path: &Path,
) -> Vec<(PathBuf, io::Result<()>)> {
    let mut results = Vec::with_capacity(paths.len());
    let mut scheduled = Vec::new();

    for path in paths {
        let abs = match validate_reboot_target(path) {
            Ok(abs) => abs,
            Err(err) => {
                results.push((path.clone(), Err(err)));
                continue;
            }
        };

        match platform_schedule_delete_on_reboot(&abs) {
            Ok(()) => {
                scheduled.push(PendingRebootEntry {
                    path: abs,
                    scheduled_at_unix: now_unix_secs(),
                });
                results.push((path.clone(), Ok(())));
            }
            Err(err) => results.push((path.clone(), Err(err))),
        }
    }

    if !scheduled.is_empty() {
        let _ = record_reboot_entries_in(&scheduled, registry_path);
    }

    results
}

/// List all pending reboot-delete entries tracked by Zap in
/// `%LOCALAPPDATA%\zap\reboot_pending.json`.
pub fn list_zap_reboot_entries() -> Vec<PendingRebootEntry> {
    let registry_path = default_reboot_registry_path();
    list_zap_reboot_entries_in(&registry_path)
}

/// List all pending reboot-delete entries tracked in `registry_path`.
pub fn list_zap_reboot_entries_in(registry_path: &Path) -> Vec<PendingRebootEntry> {
    let _guard = REBOOT_REGISTRY_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    load_reboot_registry_unlocked(registry_path)
}

/// Cancel a Zap-tracked reboot-delete entry from
/// `%LOCALAPPDATA%\zap\reboot_pending.json` and, on Windows when elevated,
/// best-effort remove the matching `\??\<path>` delete entry from
/// `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\PendingFileRenameOperations`.
pub fn cancel_zap_reboot_entry(path: &Path) -> io::Result<bool> {
    let registry_path = default_reboot_registry_path();
    cancel_zap_reboot_entry_in(path, &registry_path)
}

/// Deterministic variant of [`cancel_zap_reboot_entry`] targeting
/// `registry_path`.
pub fn cancel_zap_reboot_entry_in(path: &Path, registry_path: &Path) -> io::Result<bool> {
    let target_key = normalize_path_key(path);
    let removed_from_registry = {
        let _guard = REBOOT_REGISTRY_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut entries = load_reboot_registry_unlocked(registry_path);
        let before = entries.len();
        entries.retain(|entry| normalize_path_key(&entry.path) != target_key);
        let removed = entries.len() != before;
        if removed {
            write_json_atomic(registry_path, &entries)?;
        }
        removed
    };

    let removed_from_system = platform_cancel_pending_file_rename(path);
    Ok(removed_from_registry || removed_from_system)
}

#[cfg(windows)]
fn to_wide_nul(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    const LONG_PATH_THRESHOLD: usize = 240;
    const BACKSLASH: u16 = b'\\' as u16;

    let raw: Vec<u16> = path.as_os_str().encode_wide().collect();
    let mut wide = if raw.len() < LONG_PATH_THRESHOLD
        || raw.starts_with(&[BACKSLASH, BACKSLASH, b'?' as u16])
    {
        raw
    } else if raw.starts_with(&[BACKSLASH, BACKSLASH]) {
        r"\\?\UNC"
            .encode_utf16()
            .chain(raw[1..].iter().copied())
            .collect()
    } else if raw.len() > 2 && raw[1] == b':' as u16 && raw[2] == BACKSLASH {
        r"\\?\".encode_utf16().chain(raw.iter().copied()).collect()
    } else {
        raw
    };
    wide.push(0);
    wide
}

#[cfg(windows)]
fn platform_schedule_delete_on_reboot(path: &Path) -> io::Result<()> {
    const MOVEFILE_DELAY_UNTIL_REBOOT: u32 = 0x0000_0004;

    extern "system" {
        fn MoveFileExW(
            existing_file_name: *const u16,
            new_file_name: *const u16,
            flags: u32,
        ) -> i32;
    }

    let wide = to_wide_nul(path);
    // SAFETY: `wide` is a live NUL-terminated UTF-16 string; `new_file_name` is
    // null as required by `MOVEFILE_DELAY_UNTIL_REBOOT` for deletion.
    let ok = unsafe { MoveFileExW(wide.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn platform_schedule_delete_on_reboot(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "schedule delete on reboot is only supported on Windows",
    ))
}

#[cfg(any(windows, test))]
fn to_nt_pending_path(path: &Path) -> String {
    let raw_initial = path.to_string_lossy();
    let needs_abs = !raw_initial.starts_with(r"\\") && !raw_initial.starts_with(r"\??\");
    let resolved = if needs_abs {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let raw = resolved.to_string_lossy().replace('/', "\\");
    let trimmed = raw.trim_end_matches('\\');
    if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\??\UNC\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        format!(r"\??\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\") {
        format!(r"\??\UNC\{rest}")
    } else if trimmed.starts_with(r"\??\") {
        trimmed.to_string()
    } else {
        format!(r"\??\{trimmed}")
    }
}

/// Parse a `PendingFileRenameOperations` `REG_MULTI_SZ` UTF-16 buffer into
/// `(source, destination)` pairs. Empty `destination` strings indicate a
/// scheduled deletion rather than a rename.
#[cfg(any(windows, test))]
fn parse_pending_file_rename_ops(units: &[u16]) -> Vec<(Vec<u16>, Vec<u16>)> {
    let mut pairs = Vec::new();
    let mut i = 0usize;
    let len = units.len();

    while i < len && units[i] != 0 {
        let src_start = i;
        while i < len && units[i] != 0 {
            i += 1;
        }
        let src = units[src_start..i].to_vec();
        if i < len {
            i += 1; // skip NUL terminating src
        }

        let dst = if i < len {
            let dst_start = i;
            while i < len && units[i] != 0 {
                i += 1;
            }
            let slice = units[dst_start..i].to_vec();
            if i < len {
                i += 1; // skip NUL terminating dst
            }
            slice
        } else {
            Vec::new()
        };

        pairs.push((src, dst));
    }

    pairs
}

/// Serialize `(source, destination)` pairs back into a `REG_MULTI_SZ` UTF-16
/// buffer for `PendingFileRenameOperations`.
#[cfg(any(windows, test))]
fn serialize_pending_file_rename_ops(pairs: &[(Vec<u16>, Vec<u16>)]) -> Vec<u16> {
    let mut out = Vec::new();
    for (src, dst) in pairs {
        out.extend_from_slice(src);
        out.push(0);
        out.extend_from_slice(dst);
        out.push(0);
    }
    out.push(0);
    out
}

/// Remove scheduled-delete entries (`dst.is_empty()`) matching `target_nt_path`
/// (case-insensitively). Returns `true` if at least one entry was removed.
#[cfg(any(windows, test))]
fn remove_pending_delete_entry(
    pairs: &mut Vec<(Vec<u16>, Vec<u16>)>,
    target_nt_path: &str,
) -> bool {
    let needle = target_nt_path.trim_end_matches('\\').to_lowercase();
    let before = pairs.len();
    pairs.retain(|(src, dst)| {
        if !dst.is_empty() {
            return true;
        }
        let src_str = String::from_utf16_lossy(src);
        src_str.trim_end_matches('\\').to_lowercase() != needle
    });
    pairs.len() != before
}

#[cfg(windows)]
fn platform_cancel_pending_file_rename(path: &Path) -> bool {
    use std::ffi::c_void;

    type Hkey = *mut c_void;
    const HKEY_LOCAL_MACHINE: Hkey = -2_147_483_646isize as Hkey;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_MULTI_SZ: u32 = 7;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_MORE_DATA: i32 = 234;
    const MAX_PENDING_OPS_BYTES: usize = 4 * 1024 * 1024;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: Hkey,
            sub_key: *const u16,
            options: u32,
            sam_desired: u32,
            result: *mut Hkey,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: Hkey,
            value_name: *const u16,
            reserved: *const u32,
            value_type: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hkey: Hkey,
            value_name: *const u16,
            reserved: u32,
            value_type: u32,
            data: *const u8,
            data_len: u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: Hkey, value_name: *const u16) -> i32;
        fn RegCloseKey(hkey: Hkey) -> i32;
    }

    struct RegKeyGuard(Hkey);
    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was opened by `RegOpenKeyExW` and is closed once.
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    let subkey: Vec<u16> = r"SYSTEM\CurrentControlSet\Control\Session Manager"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let value_name: Vec<u16> = "PendingFileRenameOperations"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut raw_key: Hkey = std::ptr::null_mut();
    // SAFETY: `subkey` is NUL-terminated and outlives the call.
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_READ | KEY_WRITE,
            &mut raw_key,
        )
    } != ERROR_SUCCESS
    {
        return false;
    }
    let key = RegKeyGuard(raw_key);

    let mut value_type = 0u32;
    let mut byte_len = 0u32;
    // SAFETY: querying required byte length with null data pointer.
    let size_status = unsafe {
        RegQueryValueExW(
            key.0,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if size_status != ERROR_SUCCESS
        || value_type != REG_MULTI_SZ
        || byte_len == 0
        || (byte_len as usize) > MAX_PENDING_OPS_BYTES
    {
        return false;
    }

    let mut buf = vec![0u8; byte_len as usize];
    let mut actual_len = byte_len;
    // SAFETY: `buf` has capacity `actual_len` bytes.
    let read_status = unsafe {
        RegQueryValueExW(
            key.0,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            buf.as_mut_ptr(),
            &mut actual_len,
        )
    };
    if read_status == ERROR_MORE_DATA || read_status != ERROR_SUCCESS || value_type != REG_MULTI_SZ
    {
        return false;
    }

    let u16_len = (actual_len as usize).min(buf.len()) / 2;
    let units: Vec<u16> = buf[..u16_len * 2]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes(*chunk))
        .collect();

    let mut pairs = parse_pending_file_rename_ops(&units);
    let target_nt = to_nt_pending_path(path);
    if !remove_pending_delete_entry(&mut pairs, &target_nt) {
        return false;
    }

    if pairs.is_empty() {
        // SAFETY: `key.0` is open with `KEY_WRITE` and `value_name` is NUL-terminated.
        unsafe { RegDeleteValueW(key.0, value_name.as_ptr()) == ERROR_SUCCESS }
    } else {
        let updated_units = serialize_pending_file_rename_ops(&pairs);
        let mut out_bytes = Vec::with_capacity(updated_units.len() * 2);
        for unit in updated_units {
            out_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        // SAFETY: `key.0` is open with `KEY_WRITE` and `out_bytes` is a valid buffer.
        unsafe {
            RegSetValueExW(
                key.0,
                value_name.as_ptr(),
                0,
                REG_MULTI_SZ,
                out_bytes.as_ptr(),
                out_bytes.len() as u32,
            ) == ERROR_SUCCESS
        }
    }
}

#[cfg(not(windows))]
fn platform_cancel_pending_file_rename(_path: &Path) -> bool {
    false
}

/// Probe whether `path` is currently unlocked for deletion without modifying
/// or following symlinks/reparse points.
///
/// On Windows, opens the path with `CreateFileW` (`DELETE` access,
/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, `OPEN_EXISTING`,
/// `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`) and immediately
/// closes the handle. Returns `true` if the path no longer exists or can be
/// opened for delete without a sharing/lock violation.
#[cfg(windows)]
pub fn probe_path_unlocked(path: &Path) -> bool {
    use std::ffi::c_void;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};

    #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
    type HANDLE = *mut c_void;

    const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
    const DELETE_ACCESS: u32 = 0x0001_0000;
    const FILE_SHARE_READ: u32 = 0x01;
    const FILE_SHARE_WRITE: u32 = 0x02;
    const FILE_SHARE_DELETE: u32 = 0x04;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PATH_NOT_FOUND: i32 = 3;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;

    extern "system" {
        fn CreateFileW(
            lpFileName: *const u16,
            dwDesiredAccess: u32,
            dwShareMode: u32,
            lpSecurityAttributes: *const c_void,
            dwCreationDisposition: u32,
            dwFlagsAndAttributes: u32,
            hTemplateFile: HANDLE,
        ) -> HANDLE;
    }

    let wide = to_wide_nul(path);
    // SAFETY: `wide` is a live NUL-terminated UTF-16 path. `OPEN_EXISTING`
    // cannot create files, and `FILE_FLAG_OPEN_REPARSE_POINT` prevents
    // following symlinks or junctions.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
        // SAFETY: `CreateFileW` transferred ownership of this valid handle.
        let _owned = unsafe { OwnedHandle::from_raw_handle(handle) };
        return true;
    }

    match io::Error::last_os_error().raw_os_error() {
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => true,
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) => false,
        _ => false,
    }
}

/// Probe whether `path` is unlocked on non-Windows platforms.
///
/// Unix unlink semantics do not block on open file descriptors, so a path is
/// considered unlocked whether it currently exists or is already gone.
#[cfg(not(windows))]
pub fn probe_path_unlocked(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(err) => err.kind() == io::ErrorKind::NotFound,
    }
}

/// Handle controlling a background lock-watching thread started by
/// [`start_lock_watch`]. Dropping the handle cancels the watcher.
pub struct LockWatchHandle {
    cancel: Arc<AtomicBool>,
    wake: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<thread::JoinHandle<()>>,
}

impl LockWatchHandle {
    /// Request cancellation of the background lock-watch thread.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let (lock, cvar) = &*self.wake;
        let mut stopped = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *stopped = true;
        cvar.notify_all();
    }

    /// Wait for the background lock-watch thread to exit.
    pub fn join(mut self) {
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LockWatchHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Spawn a low-frequency background thread that polls `probe_path_unlocked` on
/// `paths` until every path is unlocked or [`LockWatchHandle::cancel`] is
/// called. Invokes `on_unlocked` whenever one or more paths become unlocked.
pub fn start_lock_watch<F>(
    paths: Vec<PathBuf>,
    poll_interval: Duration,
    mut on_unlocked: F,
) -> LockWatchHandle
where
    F: FnMut(Vec<PathBuf>) + Send + 'static,
{
    let cancel = Arc::new(AtomicBool::new(false));
    let wake = Arc::new((Mutex::new(false), Condvar::new()));

    let cancel_thread = Arc::clone(&cancel);
    let wake_thread = Arc::clone(&wake);
    let interval = if poll_interval.is_zero() {
        Duration::from_millis(1)
    } else {
        poll_interval
    };

    let worker = thread::Builder::new()
        .name("zap-lock-watch".to_string())
        .spawn(move || {
            let mut remaining = paths;
            while !remaining.is_empty() && !cancel_thread.load(Ordering::Acquire) {
                let mut unlocked = Vec::new();
                let mut still_locked = Vec::new();
                for path in remaining {
                    if cancel_thread.load(Ordering::Acquire) {
                        return;
                    }
                    if probe_path_unlocked(&path) {
                        unlocked.push(path);
                    } else {
                        still_locked.push(path);
                    }
                }

                if !unlocked.is_empty() && !cancel_thread.load(Ordering::Acquire) {
                    on_unlocked(unlocked);
                }

                remaining = still_locked;
                if remaining.is_empty() || cancel_thread.load(Ordering::Acquire) {
                    break;
                }

                let (lock, cvar) = &*wake_thread;
                let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let _ = cvar.wait_timeout_while(guard, interval, |stopped| !*stopped);
            }
        })
        .ok();

    LockWatchHandle {
        cancel,
        wake,
        worker,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn unique_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zap-reboot-delete-{tag}-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn registry_record_list_and_cancel_roundtrip() {
        let dir = unique_test_dir("registry");
        let registry = dir.join("reboot_pending.json");
        let file_a = dir.join("locked_a.bin");
        let file_b = dir.join("locked_b.bin");

        assert!(list_zap_reboot_entries_in(&registry).is_empty());

        let entry_a = record_reboot_entry_in(&file_a, &registry).expect("record a");
        let entry_b = record_reboot_entry_in(&file_b, &registry).expect("record b");
        // Re-recording the same path deduplicates instead of duplicating.
        let _ = record_reboot_entry_in(&file_a, &registry).expect("re-record a");

        let listed = list_zap_reboot_entries_in(&registry);
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|e| e.path == entry_a.path));
        assert!(listed.iter().any(|e| e.path == entry_b.path));

        assert!(cancel_zap_reboot_entry_in(&file_a, &registry).expect("cancel a"));
        assert!(!cancel_zap_reboot_entry_in(&file_a, &registry).expect("cancel a again"));

        let remaining = list_zap_reboot_entries_in(&registry);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].path, entry_b.path);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_registry_tolerates_corrupt_json() {
        let dir = unique_test_dir("corrupt");
        let registry = dir.join("reboot_pending.json");
        fs::write(&registry, b"{ not valid json").expect("write corrupt json");
        assert!(list_zap_reboot_entries_in(&registry).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn schedule_refuses_protected_and_root_paths() {
        let dir = unique_test_dir("protected");
        let registry = dir.join("reboot_pending.json");

        #[cfg(windows)]
        let targets = vec![PathBuf::from(r"C:\"), PathBuf::from(r"C:\Windows")];
        #[cfg(not(windows))]
        let targets = vec![PathBuf::from("/"), PathBuf::from("/etc")];

        let results = schedule_delete_on_reboot_in(&targets, &registry);
        assert_eq!(results.len(), targets.len());
        for (path, outcome) in results {
            let err = outcome.expect_err(&format!("expected refusal for {}", path.display()));
            assert!(
                matches!(
                    err.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::PermissionDenied
                ),
                "unexpected error kind for {}: {:?}",
                path.display(),
                err.kind()
            );
        }
        assert!(list_zap_reboot_entries_in(&registry).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn schedule_refuses_symlinks() {
        let dir = unique_test_dir("symlink");
        let registry = dir.join("reboot_pending.json");
        let target = dir.join("real.txt");
        let link = dir.join("link.txt");
        fs::write(&target, b"real").expect("write target");

        #[cfg(windows)]
        let link_res = std::os::windows::fs::symlink_file(&target, &link);
        #[cfg(unix)]
        let link_res = std::os::unix::fs::symlink(&target, &link);

        if link_res.is_ok() {
            let results = schedule_delete_on_reboot_in(std::slice::from_ref(&link), &registry);
            assert_eq!(results.len(), 1);
            let err = results[0].1.as_ref().expect_err("expected symlink refusal");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(list_zap_reboot_entries_in(&registry).is_empty());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_file_rename_ops_parse_filter_and_serialize() {
        let mut raw = Vec::<u16>::new();
        // Pair 1: scheduled delete of C:\temp\locked.txt (empty destination)
        raw.extend(r"\??\C:\temp\locked.txt".encode_utf16());
        raw.push(0);
        raw.push(0);
        // Pair 2: scheduled rename (non-empty destination, must not be removed)
        raw.extend(r"\??\C:\temp\old.txt".encode_utf16());
        raw.push(0);
        raw.extend(r"\??\C:\temp\new.txt".encode_utf16());
        raw.push(0);
        // Pair 3: another scheduled delete
        raw.extend(r"\??\C:\temp\other.txt".encode_utf16());
        raw.push(0);
        raw.push(0);
        // Final MULTI_SZ terminator
        raw.push(0);

        let mut pairs = parse_pending_file_rename_ops(&raw);
        assert_eq!(pairs.len(), 3);
        assert!(pairs[0].1.is_empty());
        assert!(!pairs[1].1.is_empty());
        assert!(pairs[2].1.is_empty());

        // Matching rename entry is preserved because dst is non-empty.
        assert!(!remove_pending_delete_entry(
            &mut pairs,
            r"\??\C:\temp\old.txt"
        ));
        assert_eq!(pairs.len(), 3);

        // Case-insensitive delete match is removed.
        assert!(remove_pending_delete_entry(
            &mut pairs,
            r"\??\c:\TEMP\LOCKED.TXT"
        ));
        assert_eq!(pairs.len(), 2);

        let roundtrip = serialize_pending_file_rename_ops(&pairs);
        let reparsed = parse_pending_file_rename_ops(&roundtrip);
        assert_eq!(reparsed, pairs);
    }

    #[test]
    fn to_nt_pending_path_formats_drive_and_unc_paths() {
        assert_eq!(
            to_nt_pending_path(Path::new(r"\\?\C:\foo\bar.txt")),
            r"\??\C:\foo\bar.txt"
        );
        assert_eq!(
            to_nt_pending_path(Path::new(r"\\?\UNC\server\share\file.txt")),
            r"\??\UNC\server\share\file.txt"
        );
    }

    #[test]
    fn probe_path_unlocked_handles_unlocked_and_missing_paths() {
        let dir = unique_test_dir("probe");
        let file = dir.join("sample.txt");
        fs::write(&file, b"hello").expect("write file");

        assert!(probe_path_unlocked(&file));
        fs::remove_file(&file).expect("remove file");
        assert!(probe_path_unlocked(&file));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn probe_path_unlocked_detects_windows_sharing_lock() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = unique_test_dir("probe-lock");
        let file = dir.join("exclusive.bin");
        fs::write(&file, b"locked").expect("write file");

        let locked = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&file)
            .expect("open exclusively");

        assert!(
            !probe_path_unlocked(&file),
            "exclusively locked file must report locked"
        );

        drop(locked);
        assert!(
            probe_path_unlocked(&file),
            "file must report unlocked after handle is closed"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_watch_invokes_callback_for_unlocked_paths() {
        let dir = unique_test_dir("watch-cb");
        let file = dir.join("ready.txt");
        fs::write(&file, b"ok").expect("write file");

        let (tx, rx) = std::sync::mpsc::channel();
        let handle = start_lock_watch(
            vec![file.clone()],
            Duration::from_millis(10),
            move |paths| {
                let _ = tx.send(paths);
            },
        );

        let unlocked = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("watcher should report unlocked path");
        assert_eq!(unlocked, vec![file]);
        handle.join();

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn lock_watch_waits_for_unlock_and_supports_cancel() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = unique_test_dir("watch-lock");
        let file_unlock = dir.join("will_unlock.bin");
        let file_cancel = dir.join("stays_locked.bin");
        fs::write(&file_unlock, b"1").expect("write file_unlock");
        fs::write(&file_cancel, b"2").expect("write file_cancel");

        // 1. Verify callback fires only after lock is released.
        let lock_guard = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&file_unlock)
            .expect("lock file_unlock");

        let (tx, rx) = std::sync::mpsc::channel();
        let handle = start_lock_watch(
            vec![file_unlock.clone()],
            Duration::from_millis(15),
            move |paths| {
                let _ = tx.send(paths);
            },
        );

        assert!(
            rx.recv_timeout(Duration::from_millis(60)).is_err(),
            "callback must not fire while file is still locked"
        );

        drop(lock_guard);
        let unlocked = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("callback should fire once file is unlocked");
        assert_eq!(unlocked, vec![file_unlock]);
        handle.join();

        // 2. Verify cancel stops the watcher promptly without firing callback.
        let _stay_locked = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&file_cancel)
            .expect("lock file_cancel");

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        let cancel_handle =
            start_lock_watch(vec![file_cancel], Duration::from_secs(30), move |_| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
            });
        cancel_handle.cancel();
        cancel_handle.join();
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        drop(_stay_locked);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_watch_cancel_on_empty_is_clean() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        let handle = start_lock_watch(Vec::new(), Duration::from_secs(10), move |_| {
            calls_cb.fetch_add(1, Ordering::SeqCst);
        });
        handle.cancel();
        handle.join();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
