//! Thin Win32 helpers used by the scan and delete pipelines.
//!
//! All FFI here is gated on `#[cfg(windows)]`. Each function is a small,
//! single-syscall wrapper that replaces a heavier Rust-stdlib path:
//!
//! * [`is_reparse_point`] replaces `std::fs::symlink_metadata` for the
//!   reparse-attribute check. One syscall (`GetFileAttributesW`) instead of
//!   the open-query-close dance behind `symlink_metadata`.
//!
//! * [`force_delete`] issues a `FILE_DISPOSITION_INFO_EX` with POSIX
//!   semantics and `IGNORE_READONLY_ATTRIBUTE` so a read-only file, or one
//!   another process opened with `FILE_SHARE_DELETE`, is unlinked
//!   immediately (Win10 1709+). The
//!   fast tree delete uses it as its primary path; the std-based helpers use
//!   it as a last-resort retry.
//!
//! * [`for_each_dir_entry`] enumerates a directory with `FindFirstFileExW`,
//!   returning attributes and sizes without per-entry metadata syscalls.
//!
//! No external dependencies — declarations follow the same `extern "system"`
//! pattern that `main.rs` already uses for `AllocConsole`/`FreeConsole`.
#![cfg(windows)]

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

// ---------- Win32 type / constant declarations ----------------------------

// `HANDLE` is the canonical Win32 type name; suppress the `upper_case_acronyms`
// lint so the FFI signatures read like the official documentation.
#[allow(clippy::upper_case_acronyms, non_camel_case_types)]
type HANDLE = *mut c_void;

const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;

/// `GetFileAttributesW` returns this when the call fails.
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;

pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// `DELETE` access right from `winnt.h`.
const DELETE_ACCESS: u32 = 0x0001_0000;

pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;

const FILE_SHARE_READ: u32 = 0x01;
const FILE_SHARE_WRITE: u32 = 0x02;
const FILE_SHARE_DELETE: u32 = 0x04;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// Required for `CreateFileW` to open a directory handle.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

/// FINDEX_INFO_LEVELS::FindExInfoBasic — skips the 8.3 short-name lookup.
const FIND_EX_INFO_BASIC: i32 = 1;
/// FINDEX_SEARCH_OPS::FindExSearchNameMatch.
const FIND_EX_SEARCH_NAME_MATCH: i32 = 0;
/// Larger kernel buffer per directory query: fewer syscalls on big folders.
const FIND_FIRST_EX_LARGE_FETCH: u32 = 0x02;

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_NO_MORE_FILES: i32 = 18;

/// Paths at least this long get the `\\?\` prefix so Win32 calls are not
/// limited by `MAX_PATH` (std does the same internally).
const LONG_PATH_THRESHOLD: usize = 240;

const FILE_DISPOSITION_FLAG_DELETE: u32 = 0x01;
const FILE_DISPOSITION_FLAG_POSIX_SEMANTICS: u32 = 0x02;
const FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE: u32 = 0x10;

#[repr(C)]
#[allow(non_snake_case)]
struct FileDispositionInfoEx {
    Flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FileTime {
    low: u32,
    high: u32,
}

#[repr(C)]
#[allow(non_snake_case)]
struct Win32FindDataW {
    dwFileAttributes: u32,
    ftCreationTime: FileTime,
    ftLastAccessTime: FileTime,
    ftLastWriteTime: FileTime,
    nFileSizeHigh: u32,
    nFileSizeLow: u32,
    dwReserved0: u32,
    dwReserved1: u32,
    cFileName: [u16; 260],
    cAlternateFileName: [u16; 14],
}

#[repr(C)]
#[allow(non_snake_case)]
struct Win32FileAttributeData {
    dwFileAttributes: u32,
    ftCreationTime: FileTime,
    ftLastAccessTime: FileTime,
    ftLastWriteTime: FileTime,
    nFileSizeHigh: u32,
    nFileSizeLow: u32,
}

const GET_FILE_EX_INFO_STANDARD: i32 = 0;

extern "system" {
    fn FindFirstFileExW(
        lpFileName: *const u16,
        fInfoLevelId: i32,
        lpFindFileData: *mut c_void,
        fSearchOp: i32,
        lpSearchFilter: *const c_void,
        dwAdditionalFlags: u32,
    ) -> HANDLE;
    fn FindNextFileW(hFindFile: HANDLE, lpFindFileData: *mut c_void) -> i32;
    fn FindClose(hFindFile: HANDLE) -> i32;
    fn GetFileAttributesW(lpFileName: *const u16) -> u32;
    fn GetFileAttributesExW(
        lpFileName: *const u16,
        fInfoLevelId: i32,
        lpFileInformation: *mut c_void,
    ) -> i32;
    fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: u32,
        dwShareMode: u32,
        lpSecurityAttributes: *const c_void,
        dwCreationDisposition: u32,
        dwFlagsAndAttributes: u32,
        hTemplateFile: HANDLE,
    ) -> HANDLE;
    fn SetFileInformationByHandle(
        hFile: HANDLE,
        FileInformationClass: i32,
        lpFileInformation: *const c_void,
        dwBufferSize: u32,
    ) -> i32;
    fn GetFileInformationByHandle(hFile: HANDLE, lpFileInformation: *mut c_void) -> i32;
    fn GetFinalPathNameByHandleW(hFile: HANDLE, path: *mut u16, len: u32, flags: u32) -> u32;
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const u8) -> *const c_void;
}

/// Opaque handle to a dynamically loaded Windows DLL.
#[derive(Clone, Copy)]
pub struct DllHandle(*mut c_void);

// SAFETY: HMODULE values are process-global and thread-safe for GetProcAddress.
unsafe impl Send for DllHandle {}
// SAFETY: HMODULE values are process-global and thread-safe for GetProcAddress.
unsafe impl Sync for DllHandle {}

impl DllHandle {
    /// Resolve an exported symbol by NUL-terminated ASCII name.
    pub fn proc(self, proc_nul: &[u8]) -> Option<*const c_void> {
        // SAFETY: `self.0` came from `LoadLibraryW` and `proc_nul` is NUL-terminated.
        let proc = unsafe { GetProcAddress(self.0, proc_nul.as_ptr()) };
        (!proc.is_null()).then_some(proc)
    }
}

/// Dynamically load a Windows DLL by NUL-terminated UTF-16 name.
pub fn load_dll(name_nul: &[u16]) -> Option<DllHandle> {
    // SAFETY: `name_nul` is NUL-terminated and outlives the call.
    let module = unsafe { LoadLibraryW(name_nul.as_ptr()) };
    (!module.is_null()).then_some(DllHandle(module))
}

#[repr(C)]
#[allow(non_snake_case)]
struct ByHandleFileInformation {
    dwFileAttributes: u32,
    ftCreationTime: FileTime,
    ftLastAccessTime: FileTime,
    ftLastWriteTime: FileTime,
    dwVolumeSerialNumber: u32,
    nFileSizeHigh: u32,
    nFileSizeLow: u32,
    nNumberOfLinks: u32,
    nFileIndexHigh: u32,
    nFileIndexLow: u32,
}

/// `GetFileInformationByHandle` on a raw handle.
fn handle_info(handle: HANDLE) -> io::Result<ByHandleFileInformation> {
    // SAFETY: an all-zero BY_HANDLE_FILE_INFORMATION is a valid bit pattern.
    let mut info: ByHandleFileInformation = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is live for the call and `info` is a valid out-buffer.
    if unsafe { GetFileInformationByHandle(handle, &mut info as *mut _ as *mut c_void) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Non-destructive identity for an explicit retry review. A metadata-only
/// handle can be opened even when a normal reader would hit a sharing lock.
/// Do not follow the leaf link and never retain a handle across the operation.
pub(crate) fn retry_file_identity(path: &Path) -> Option<[u64; 5]> {
    let wide = to_wide(path);
    // SAFETY: wide is a live NUL-terminated path. Request no file access;
    // OPEN_EXISTING cannot create a target. All sharing modes stay allowed.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: CreateFileW transferred this non-invalid handle to us.
    let owned = unsafe { OwnedHandle::from_raw_handle(h as _) };
    let info = handle_info(owned.as_raw_handle() as HANDLE).ok()?;
    let combine = |hi: u32, lo: u32| (u64::from(hi) << 32) | u64::from(lo);
    let id = combine(info.nFileIndexHigh, info.nFileIndexLow);
    if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0
        || info.nNumberOfLinks != 1
        || id == 0
    {
        return None;
    }
    Some([
        info.dwVolumeSerialNumber.into(),
        id,
        combine(info.ftCreationTime.high, info.ftCreationTime.low),
        combine(info.ftLastWriteTime.high, info.ftLastWriteTime.low),
        combine(info.nFileSizeHigh, info.nFileSizeLow),
    ])
}

/// Number of hard links to an open file. Overwriting a file with more than
/// one link would destroy the data seen through the other names too.
pub fn link_count(file: &std::fs::File) -> io::Result<u32> {
    Ok(handle_info(file.as_raw_handle() as HANDLE)?.nNumberOfLinks)
}

// ---------- Helpers --------------------------------------------------------

/// UTF-16 path without the trailing NUL, prefixed with `\\?\` (or
/// `\\?\UNC\`) when it is long enough to hit the `MAX_PATH` limit.
/// Relative paths are left alone: the verbatim prefix requires absolute ones.
fn wide_path(path: &Path) -> Vec<u16> {
    const BACKSLASH: u16 = b'\\' as u16;
    let raw: Vec<u16> = path.as_os_str().encode_wide().collect();
    if raw.len() < LONG_PATH_THRESHOLD || raw.starts_with(&[BACKSLASH, BACKSLASH, b'?' as u16]) {
        return raw;
    }
    let prefix: &str = if raw.starts_with(&[BACKSLASH, BACKSLASH]) {
        r"\\?\UNC"
    } else if raw.len() > 2 && raw[1] == b':' as u16 && raw[2] == BACKSLASH {
        r"\\?\"
    } else {
        return raw;
    };
    let skip = if prefix.ends_with("UNC") { 1 } else { 0 };
    prefix
        .encode_utf16()
        .chain(raw[skip..].iter().copied())
        .collect()
}

fn to_wide(path: &Path) -> Vec<u16> {
    let mut wide = wide_path(path);
    wide.push(0);
    wide
}

/// Encode an `OsStr` as UTF-16 into a stack buffer when short (≤ 259 units),
/// falling back to a heap `Vec<u16>` only for longer strings.
#[inline]
pub fn with_wide_stack<R>(os: &std::ffi::OsStr, nul: bool, f: impl FnOnce(&[u16]) -> R) -> R {
    let mut stack = [0u16; 260];
    let mut len = 0usize;
    let limit = if nul { 259 } else { 260 };
    let mut iter = os.encode_wide();
    while len < limit {
        match iter.next() {
            Some(unit) => {
                stack[len] = unit;
                len += 1;
            }
            None => {
                if nul {
                    stack[len] = 0;
                    len += 1;
                }
                return f(&stack[..len]);
            }
        }
    }
    let mut heap = Vec::with_capacity(len + 32);
    heap.extend_from_slice(&stack[..len]);
    heap.extend(iter);
    if nul {
        heap.push(0);
    }
    f(&heap)
}

/// Call `f` with a NUL-terminated UTF-16 path, using the stack for paths
/// shorter than `LONG_PATH_THRESHOLD` and adding `\\?\` only when needed.
#[inline]
fn with_wide_path_nul<R>(path: &Path, f: impl FnOnce(&[u16]) -> R) -> R {
    let mut stack = [0u16; 260];
    let mut len = 0usize;
    let mut iter = path.as_os_str().encode_wide();
    while len < LONG_PATH_THRESHOLD {
        match iter.next() {
            Some(unit) => {
                stack[len] = unit;
                len += 1;
            }
            None => {
                stack[len] = 0;
                return f(&stack[..=len]);
            }
        }
    }
    let heap = to_wide(path);
    f(&heap)
}

/// Difference in seconds between the Windows FILETIME epoch (1601-01-01) and
/// the Unix epoch (1970-01-01).
const WINDOWS_TO_UNIX_EPOCH_SECS: u64 = 11_644_473_600;
const FILETIME_TICKS_PER_SEC: u64 = 10_000_000;
const WINDOWS_TO_UNIX_EPOCH_TICKS: u64 = WINDOWS_TO_UNIX_EPOCH_SECS * FILETIME_TICKS_PER_SEC;

/// Convert a Windows FILETIME (100ns ticks since 1601-01-01 UTC) to `SystemTime`.
#[inline]
fn filetime_ticks_to_system_time(ticks: u64) -> Option<std::time::SystemTime> {
    if ticks == 0 {
        return None;
    }
    if ticks >= WINDOWS_TO_UNIX_EPOCH_TICKS {
        let unix_ticks = ticks - WINDOWS_TO_UNIX_EPOCH_TICKS;
        let secs = unix_ticks / FILETIME_TICKS_PER_SEC;
        let nanos = ((unix_ticks % FILETIME_TICKS_PER_SEC) * 100) as u32;
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
    } else {
        let before_ticks = WINDOWS_TO_UNIX_EPOCH_TICKS - ticks;
        let secs = before_ticks / FILETIME_TICKS_PER_SEC;
        let nanos = ((before_ticks % FILETIME_TICKS_PER_SEC) * 100) as u32;
        std::time::UNIX_EPOCH.checked_sub(std::time::Duration::new(secs, nanos))
    }
}

#[inline]
#[cfg(test)]
fn filetime_i64_to_system_time(ticks: i64) -> Option<std::time::SystemTime> {
    if ticks <= 0 {
        return None;
    }
    filetime_ticks_to_system_time(ticks as u64)
}

/// One child returned by [`for_each_dir_entry`].
pub struct RawDirEntry<'a> {
    pub name: &'a [u16],
    pub attributes: u32,
    pub size: u64,
    /// NT directory listings include allocation size. FindFirstFile does not.
    pub allocated: Option<u64>,
    last_write_time_ticks: u64,
}

impl RawDirEntry<'_> {
    #[inline]
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    /// Symlinks, junctions and other reparse points: never traversed.
    #[inline]
    pub fn is_reparse_point(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    /// Lazily convert the directory listing's `LastWriteTime` FILETIME to `SystemTime`.
    /// Unfiltered deletion never pays for this conversion.
    #[inline]
    pub fn modified_time(&self) -> Option<std::time::SystemTime> {
        filetime_ticks_to_system_time(self.last_write_time_ticks)
    }
}

/// Enumerate the direct children of `dir` (excluding `.` and `..`).
///
/// Uses `FindFirstFileExW` with `FindExInfoBasic` + `FIND_FIRST_EX_LARGE_FETCH`:
/// attributes and sizes come straight from the directory query, so callers
/// need no per-entry metadata syscall.
pub fn for_each_dir_entry(dir: &Path, mut f: impl FnMut(RawDirEntry<'_>)) -> io::Result<()> {
    for_each_dir_entry_while(dir, |entry| {
        f(entry);
        true
    })
}

pub(crate) fn for_each_dir_entry_while(
    dir: &Path,
    mut f: impl FnMut(RawDirEntry<'_>) -> bool,
) -> io::Result<()> {
    let mut pattern = wide_path(dir);
    if pattern.last() != Some(&(b'\\' as u16)) {
        pattern.push(b'\\' as u16);
    }
    pattern.extend([b'*' as u16, 0]);

    // SAFETY: an all-zero WIN32_FIND_DATAW is a valid bit pattern.
    let mut data: Win32FindDataW = unsafe { std::mem::zeroed() };
    // SAFETY: `pattern` is NUL-terminated; `data` is a valid out-buffer.
    let handle = unsafe {
        FindFirstFileExW(
            pattern.as_ptr(),
            FIND_EX_INFO_BASIC,
            &mut data as *mut _ as *mut c_void,
            FIND_EX_SEARCH_NAME_MATCH,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        // An empty drive root reports "not found" rather than an empty set.
        return if err.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) {
            Ok(())
        } else {
            Err(err)
        };
    }

    let result = loop {
        let len = data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(data.cFileName.len());
        let name = &data.cFileName[..len];
        if !is_dot_entry(name)
            && !f(RawDirEntry {
                name,
                attributes: data.dwFileAttributes,
                size: (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow),
                allocated: None,
                last_write_time_ticks: (u64::from(data.ftLastWriteTime.high) << 32)
                    | u64::from(data.ftLastWriteTime.low),
            })
        {
            break Ok(());
        }
        // SAFETY: `handle` is a live find handle and `data` a valid buffer.
        if unsafe { FindNextFileW(handle, &mut data as *mut _ as *mut c_void) } == 0 {
            let err = io::Error::last_os_error();
            break if err.raw_os_error() == Some(ERROR_NO_MORE_FILES) {
                Ok(())
            } else {
                Err(err)
            };
        }
    };

    // SAFETY: `handle` came from FindFirstFileExW and is closed exactly once.
    unsafe {
        FindClose(handle);
    }
    result
}

#[inline]
fn is_dot_entry(name: &[u16]) -> bool {
    name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16]
}

// ---------- Handle-based traversal -----------------------------------------

const FILE_LIST_DIRECTORY: u32 = 0x0001;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const SYNCHRONIZE: u32 = 0x0010_0000;
/// NT `FILE_INFORMATION_CLASS::FileDirectoryInformation`.
const NT_FILE_DIRECTORY_INFORMATION: i32 = 1;
/// Byte offsets inside `FILE_DIRECTORY_INFORMATION`.
const DIR_INFO_LAST_WRITE_TIME: usize = 24;
const DIR_INFO_END_OF_FILE: usize = 40;
const DIR_INFO_ALLOCATION_SIZE: usize = 48;
const DIR_INFO_ATTRIBUTES: usize = 56;
const DIR_INFO_NAME_LENGTH: usize = 60;
const DIR_INFO_NAME: usize = 64;
const STATUS_NO_MORE_FILES: i32 = 0x8000_0006u32 as i32;
const STATUS_NO_SUCH_FILE: i32 = 0xC000_000Fu32 as i32;
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;

const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
/// Access rights for [`DirHandle::open_entry`].
pub const ACCESS_DELETE: u32 = 0x0001_0000;
pub const ACCESS_WRITE_DATA: u32 = 0x0002;
pub const ACCESS_WRITE_ATTRIBUTES: u32 = 0x0100;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x0000_4000;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *const UnicodeString,
    attributes: u32,
    security_descriptor: *const c_void,
    security_quality_of_service: *const c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status: usize,
    information: usize,
}

#[link(name = "ntdll", kind = "raw-dylib")]
extern "system" {
    fn NtOpenFile(
        file_handle: *mut HANDLE,
        desired_access: u32,
        object_attributes: *const ObjectAttributes,
        io_status_block: *mut IoStatusBlock,
        share_access: u32,
        open_options: u32,
    ) -> i32;
    fn NtClose(handle: HANDLE) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
    fn NtSetInformationFile(
        file_handle: HANDLE,
        io_status_block: *mut IoStatusBlock,
        file_information: *const c_void,
        length: u32,
        file_information_class: i32,
    ) -> i32;
    fn NtQueryInformationFile(
        file_handle: HANDLE,
        io_status_block: *mut IoStatusBlock,
        file_information: *mut c_void,
        length: u32,
        file_information_class: i32,
    ) -> i32;
    fn NtQueryDirectoryFile(
        file_handle: HANDLE,
        event: HANDLE,
        apc_routine: *const c_void,
        apc_context: *const c_void,
        io_status_block: *mut IoStatusBlock,
        file_information: *mut c_void,
        length: u32,
        file_information_class: i32,
        return_single_entry: u8,
        file_name: *const UnicodeString,
        restart_scan: u8,
    ) -> i32;
}

/// `NtOpenFile` of `name` relative to the directory handle `root`, with
/// `FILE_OPEN_REPARSE_POINT` always set: a link is opened as itself.
fn nt_open_relative_status(
    root: HANDLE,
    name: &[u16],
    access: u32,
    options: u32,
    sync: bool,
    backup_intent: bool,
) -> Result<HANDLE, i32> {
    let Ok(bytes) = u16::try_from(name.len() * 2) else {
        return Err(0xC000_000Du32 as i32); // STATUS_INVALID_PARAMETER
    };
    let object_name = UnicodeString {
        length: bytes,
        maximum_length: bytes,
        buffer: name.as_ptr(),
    };
    let attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: root,
        object_name: &object_name,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: std::ptr::null(),
        security_quality_of_service: std::ptr::null(),
    };
    let mut handle: HANDLE = std::ptr::null_mut();
    let mut io_status = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let sync_opt = if sync {
        FILE_SYNCHRONOUS_IO_NONALERT
    } else {
        0
    };
    let backup_opt = if backup_intent {
        FILE_OPEN_FOR_BACKUP_INTENT
    } else {
        0
    };
    // SAFETY: all pointers reference locals that outlive the call.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            access,
            &attributes,
            &mut io_status,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            options | sync_opt | backup_opt | FILE_OPEN_REPARSE_POINT,
        )
    };
    if status < 0 {
        Err(status)
    } else {
        Ok(handle)
    }
}

fn nt_status_to_io(status: i32) -> io::Error {
    // SAFETY: pure conversion of an NTSTATUS code.
    let code = unsafe { RtlNtStatusToDosError(status) };
    io::Error::from_raw_os_error(code as i32)
}

fn nt_open_relative(
    root: HANDLE,
    name: &[u16],
    access: u32,
    options: u32,
    sync: bool,
) -> io::Result<HANDLE> {
    nt_open_relative_status(root, name, access, options, sync, true).map_err(nt_status_to_io)
}

// ---------- Operations on an open entry ------------------------------------

/// FILE_INFO_BY_HANDLE_CLASS values.
const FILE_BASIC_INFO_CLASS: i32 = 0;
const NT_FILE_RENAME_INFORMATION: i32 = 10;
const NT_FILE_DISPOSITION_INFORMATION: i32 = 13;
const NT_FILE_DISPOSITION_INFORMATION_EX: i32 = 64;
const FILE_ATTRIBUTE_READONLY: u32 = 0x01;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

#[repr(C)]
struct FileBasicInfo {
    creation_time: i64,
    last_access_time: i64,
    last_write_time: i64,
    change_time: i64,
    file_attributes: u32,
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle() as HANDLE
}

fn set_info<T>(handle: &OwnedHandle, class: i32, info: &T, size: usize) -> io::Result<()> {
    // SAFETY: `info` points to at least `size` readable bytes laid out as
    // the structure `class` expects; `handle` is live for the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            raw(handle),
            class,
            info as *const T as *const c_void,
            size as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn nt_set_info_raw<T>(handle: HANDLE, class: i32, info: &T, size: usize) -> io::Result<()> {
    let mut io_status = IoStatusBlock {
        status: 0,
        information: 0,
    };
    // SAFETY: `info` points to at least `size` readable bytes for `class`;
    // `handle` is live for the call.
    let status = unsafe {
        NtSetInformationFile(
            handle,
            &mut io_status,
            info as *const T as *const c_void,
            size as u32,
            class,
        )
    };
    if status < 0 {
        // SAFETY: pure conversion of an NTSTATUS code.
        let code = unsafe { RtlNtStatusToDosError(status) };
        Err(io::Error::from_raw_os_error(code as i32))
    } else {
        Ok(())
    }
}

/// Delete with POSIX semantics, ignoring the read-only attribute: the name
/// disappears at once even if other handles stay open (Win10 1709+, NTFS).
/// See [`is_posix_delete_unsupported`] for the fallback signal.
pub fn delete_posix(handle: &OwnedHandle) -> io::Result<()> {
    delete_posix_raw(raw(handle))
}

fn delete_posix_raw(handle: HANDLE) -> io::Result<()> {
    let info = FileDispositionInfoEx {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    nt_set_info_raw(
        handle,
        NT_FILE_DISPOSITION_INFORMATION_EX,
        &info,
        std::mem::size_of_val(&info),
    )
}

/// Classic delete-on-close, for volumes without POSIX delete. Fails with
/// "access denied" on read-only entries; see [`clear_readonly`].
pub fn delete_legacy(handle: &OwnedHandle) -> io::Result<()> {
    delete_legacy_raw(raw(handle))
}

fn delete_legacy_raw(handle: HANDLE) -> io::Result<()> {
    let delete_file: u8 = 1; // FILE_DISPOSITION_INFORMATION { BOOLEAN DeleteFile }
    nt_set_info_raw(handle, NT_FILE_DISPOSITION_INFORMATION, &delete_file, 1)
}

/// Clear the read-only attribute (the handle needs `FILE_WRITE_ATTRIBUTES`).
/// Returns `false` when it was not set, so there was nothing to fix.
pub fn clear_readonly(handle: &OwnedHandle) -> io::Result<bool> {
    let attributes = handle_info(raw(handle))?.dwFileAttributes;
    if attributes & FILE_ATTRIBUTE_READONLY == 0 {
        return Ok(false);
    }
    let cleared = attributes & !FILE_ATTRIBUTE_READONLY;
    let info = FileBasicInfo {
        // Zero timestamps mean "leave unchanged".
        creation_time: 0,
        last_access_time: 0,
        last_write_time: 0,
        change_time: 0,
        file_attributes: if cleared == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            cleared
        },
    };
    set_info(
        handle,
        FILE_BASIC_INFO_CLASS,
        &info,
        std::mem::size_of_val(&info),
    )?;
    Ok(true)
}

/// Rename an open entry within its own directory (`new_name` is a bare
/// name). Needs `DELETE` access on the handle.
pub fn rename_in_place(handle: &OwnedHandle, new_name: &[u16]) -> io::Result<()> {
    // FILE_RENAME_INFO: { BOOLEAN ReplaceIfExists; HANDLE RootDirectory;
    // DWORD FileNameLength; WCHAR FileName[] } — name at byte offset 20.
    const NAME_LENGTH_OFFSET: usize = 16;
    const NAME_OFFSET: usize = 20;
    let name_bytes = new_name.len() * 2;
    let total = (NAME_OFFSET + name_bytes + 2).max(24);
    let mut buf = vec![0u64; total.div_ceil(8)];
    // SAFETY: `buf` holds `total` zeroed bytes, 8-byte aligned; the writes
    // below stay within it. ReplaceIfExists = 0, RootDirectory = null.
    unsafe {
        let base = buf.as_mut_ptr() as *mut u8;
        std::ptr::write(base.add(NAME_LENGTH_OFFSET) as *mut u32, name_bytes as u32);
        std::ptr::copy_nonoverlapping(
            new_name.as_ptr(),
            base.add(NAME_OFFSET) as *mut u16,
            new_name.len(),
        );
    }
    // The native call keeps a bare name in the same directory. The Win32
    // wrapper would resolve it against the process's current directory.
    nt_set_info_raw(
        raw(handle),
        NT_FILE_RENAME_INFORMATION,
        &buf[0],
        buf.len() * 8,
    )
}

/// Hard-link count of an open entry.
pub fn handle_link_count(handle: &OwnedHandle) -> io::Result<u32> {
    Ok(handle_info(raw(handle))?.nNumberOfLinks)
}

/// Lightweight handle closed via `ntdll!NtClose` directly.
pub struct NtHandle(HANDLE);

// SAFETY: Win32/NT handles may be used and closed from any thread.
unsafe impl Send for NtHandle {}
// SAFETY: methods issue independent, thread-safe syscalls.
unsafe impl Sync for NtHandle {}

impl Drop for NtHandle {
    fn drop(&mut self) {
        // SAFETY: owned by `self` and closed once.
        unsafe {
            NtClose(self.0);
        }
    }
}

impl NtHandle {
    pub fn delete_posix(&self) -> io::Result<()> {
        delete_posix_raw(self.0)
    }

    pub fn delete_legacy(&self) -> io::Result<()> {
        delete_legacy_raw(self.0)
    }
}

/// An open directory verified not to be a reparse point. Children are
/// opened *relative to this handle*, never by path, so replacing any path
/// component with a junction after the check cannot redirect a traversal
/// into another tree (which matters most for elevated runs).
pub struct DirHandle(HANDLE);

// SAFETY: a Win32 file handle may be used and closed from any thread.
unsafe impl Send for DirHandle {}
// SAFETY: every method only issues independent, thread-safe syscalls.
unsafe impl Sync for DirHandle {}

impl Drop for DirHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by `self` and closed exactly once.
        unsafe {
            NtClose(self.0);
        }
    }
}

impl DirHandle {
    /// Open the directory at `path` (the traversal root).
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_with_access(path, 0)
    }

    pub(crate) fn open_for_delete(path: &Path) -> io::Result<Self> {
        Self::open_with_access(path, ACCESS_DELETE)
    }

    fn open_with_access(path: &Path, extra: u32) -> io::Result<Self> {
        let handle = with_wide_path_nul(path, |wide| {
            // SAFETY: `wide` is NUL-terminated and outlives the call.
            unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE | extra,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                    std::ptr::null_mut(),
                )
            }
        });
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Self::verified(handle)
    }

    /// Fail unless this handle still refers to `validated`, the canonical path
    /// that passed the protection checks. An ancestor replaced by a junction
    /// between the check and the open would otherwise redirect the deletion.
    pub(crate) fn ensure_validated(&self, validated: Option<&Path>) -> io::Result<()> {
        match validated {
            Some(validated) if self.final_path()? != validated => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the folder was replaced after it was checked; nothing was deleted",
            )),
            _ => Ok(()),
        }
    }

    /// Current path of the open directory, spelled like `fs::canonicalize`.
    fn final_path(&self) -> io::Result<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let mut buf = vec![0u16; 512];
        loop {
            // SAFETY: the handle is live and the buffer length is passed along.
            let len =
                unsafe { GetFinalPathNameByHandleW(self.0, buf.as_mut_ptr(), buf.len() as u32, 0) }
                    as usize;
            if len == 0 {
                return Err(io::Error::last_os_error());
            }
            if len < buf.len() {
                return Ok(std::ffi::OsString::from_wide(&buf[..len]).into());
            }
            buf.resize(len + 1, 0);
        }
    }

    /// Open the child directory `name` of this directory.
    pub fn open_child(&self, name: &[u16]) -> io::Result<Self> {
        let handle = nt_open_relative(
            self.0,
            name,
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_DIRECTORY_FILE,
            true,
        )?;
        Self::verified(handle)
    }

    /// Open the child directory `name` with `ACCESS_DELETE` so it can be
    /// deleted on the same handle once emptied.
    pub fn open_child_for_delete(&self, name: &[u16]) -> io::Result<Self> {
        let handle = nt_open_relative(
            self.0,
            name,
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE | ACCESS_DELETE,
            FILE_DIRECTORY_FILE,
            true,
        )?;
        Self::verified(handle)
    }

    /// Delete this open directory using POSIX semantics.
    pub fn delete_posix(&self) -> io::Result<()> {
        delete_posix_raw(self.0)
    }

    /// Delete this open directory using classic delete-on-close.
    pub fn delete_legacy(&self) -> io::Result<()> {
        delete_legacy_raw(self.0)
    }

    /// Open `name` with `ACCESS_DELETE` only, closed via `NtClose`.
    pub fn open_nt_entry(&self, name: &[u16], is_dir: bool) -> io::Result<NtHandle> {
        let kind = if is_dir {
            FILE_DIRECTORY_FILE
        } else {
            FILE_NON_DIRECTORY_FILE
        };
        // Skip `FILE_OPEN_FOR_BACKUP_INTENT` on regular files to avoid extra
        // SeAccessCheck/minifilter privilege inspection; fall back to backup
        // intent if access is denied (e.g. elevated runs with SeRestorePrivilege).
        let handle = match nt_open_relative_status(self.0, name, ACCESS_DELETE, kind, false, is_dir)
        {
            Ok(h) => h,
            Err(STATUS_ACCESS_DENIED) if !is_dir => {
                nt_open_relative(self.0, name, ACCESS_DELETE, kind, false)?
            }
            Err(status) => return Err(nt_status_to_io(status)),
        };
        Ok(NtHandle(handle))
    }

    /// Open `name` with `ACCESS_DELETE` only (without forcing file vs dir), closed via `NtClose`.
    pub fn open_nt_entry_any(&self, name: &[u16]) -> io::Result<NtHandle> {
        let handle = match nt_open_relative_status(self.0, name, ACCESS_DELETE, 0, false, false) {
            Ok(h) => h,
            Err(STATUS_ACCESS_DENIED) => nt_open_relative(self.0, name, ACCESS_DELETE, 0, false)?,
            Err(status) => return Err(nt_status_to_io(status)),
        };
        Ok(NtHandle(handle))
    }

    /// Open the entry `name` of this directory itself without forcing file vs
    /// directory type — a link is always opened as itself.
    pub fn open_entry_any(&self, name: &[u16], access: u32) -> io::Result<OwnedHandle> {
        let (desired_access, sync) = if access == ACCESS_DELETE {
            (ACCESS_DELETE, false)
        } else {
            (access | FILE_READ_ATTRIBUTES | SYNCHRONIZE, true)
        };
        let handle = nt_open_relative(self.0, name, desired_access, 0, sync)?;
        // SAFETY: `handle` was just opened and is owned by nobody else.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle as _) })
    }

    /// Open the entry `name` of this directory itself — a link is opened
    /// as the link, never followed. `is_dir` must match what the listing
    /// reported: an entry that changed type in between fails to open
    /// instead of being acted on.
    pub fn open_entry(&self, name: &[u16], access: u32, is_dir: bool) -> io::Result<OwnedHandle> {
        let kind = if is_dir {
            FILE_DIRECTORY_FILE
        } else {
            FILE_NON_DIRECTORY_FILE
        };
        let (desired_access, sync) = if access == ACCESS_DELETE {
            (ACCESS_DELETE, false)
        } else {
            (access | FILE_READ_ATTRIBUTES | SYNCHRONIZE, true)
        };
        let handle = nt_open_relative(self.0, name, desired_access, kind, sync)?;
        // SAFETY: `handle` was just opened and is owned by nobody else.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle as _) })
    }

    fn verified(handle: HANDLE) -> io::Result<Self> {
        #[repr(C)]
        struct FileAttributeTagInfo {
            file_attributes: u32,
            reparse_tag: u32,
        }
        const NT_FILE_ATTRIBUTE_TAG_INFORMATION: i32 = 35;

        let dir = Self(handle); // closes the handle on every error path
        let mut tag_info = FileAttributeTagInfo {
            file_attributes: 0,
            reparse_tag: 0,
        };
        let mut io_status = IoStatusBlock {
            status: 0,
            information: 0,
        };
        // SAFETY: `dir.0` is live and `tag_info` is a valid 8-byte out-buffer.
        let status = unsafe {
            NtQueryInformationFile(
                dir.0,
                &mut io_status,
                &mut tag_info as *mut _ as *mut c_void,
                std::mem::size_of::<FileAttributeTagInfo>() as u32,
                NT_FILE_ATTRIBUTE_TAG_INFORMATION,
            )
        };
        let attributes = if status >= 0 {
            tag_info.file_attributes
        } else {
            let err = nt_status_to_io(status);
            if is_posix_delete_unsupported(&err) {
                handle_info(dir.0)?.dwFileAttributes
            } else {
                return Err(err);
            }
        };
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || attributes & FILE_ATTRIBUTE_DIRECTORY == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no longer a plain directory (replaced by a link?); not traversed",
            ));
        }
        Ok(dir)
    }

    /// Enumerate the direct children (excluding `.` and `..`) through this
    /// handle. Attributes and sizes come with the listing, as with
    /// [`for_each_dir_entry`].
    pub fn for_each_entry(&self, mut f: impl FnMut(RawDirEntry<'_>)) -> io::Result<()> {
        self.for_each_entry_while(|entry| {
            f(entry);
            true
        })
    }

    /// Like `for_each_entry`, but stops enumeration when the visitor returns false.
    pub fn for_each_entry_while(
        &self,
        mut f: impl FnMut(RawDirEntry<'_>) -> bool,
    ) -> io::Result<()> {
        let mut listing = DirListing::default();
        while let Some(entry) = listing.next(self)? {
            if !f(entry) {
                break;
            }
        }
        Ok(())
    }
}

std::thread_local! {
    static DIR_BUF_POOL: std::cell::RefCell<Vec<Vec<u64>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Resumable directory listing. Its caller owns the handle supplying the
/// kernel cursor, and must use the same handle throughout the listing.
#[derive(Default)]
pub(crate) struct DirListing {
    buf: Vec<u64>,
    offset: Option<usize>,
    calls: u32,
}

impl Drop for DirListing {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            let buf = std::mem::take(&mut self.buf);
            let _ = DIR_BUF_POOL.try_with(|pool| {
                let mut pool = pool.borrow_mut();
                if pool.len() < 4 {
                    pool.push(buf);
                }
            });
        }
    }
}

impl DirListing {
    pub(crate) fn next(&mut self, dir: &DirHandle) -> io::Result<Option<RawDirEntry<'_>>> {
        // Start with 8 KiB (1024 u64s, fits in L1 cache and covers typical
        // directories in 1 syscall); grow to 64 KiB if a second query is needed.
        if self.buf.is_empty() {
            self.buf = DIR_BUF_POOL
                .try_with(|pool| pool.borrow_mut().pop())
                .ok()
                .flatten()
                .unwrap_or_else(|| vec![0; 1024]);
        }
        loop {
            if self.offset.is_none() {
                if self.calls >= 1 && self.buf.len() < 8 * 1024 {
                    self.buf.resize(8 * 1024, 0);
                }
                self.calls += 1;
                let buf_bytes = self.buf.len() * 8;
                let mut io_status = IoStatusBlock {
                    status: 0,
                    information: 0,
                };
                // SAFETY: `dir.0` is a live synchronous directory handle and
                // `self.buf` is 8-byte aligned and writable for `buf_bytes`.
                let status = unsafe {
                    NtQueryDirectoryFile(
                        dir.0,
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        std::ptr::null(),
                        &mut io_status,
                        self.buf.as_mut_ptr().cast(),
                        buf_bytes as u32,
                        NT_FILE_DIRECTORY_INFORMATION,
                        0,
                        std::ptr::null(),
                        0,
                    )
                };
                if status < 0 {
                    return match status {
                        STATUS_NO_MORE_FILES | STATUS_NO_SUCH_FILE => Ok(None),
                        _ => Err(nt_status_to_io(status)),
                    };
                }
            }
            let buf_bytes = self.buf.len() * 8;
            let offset = self.offset.unwrap_or(0);
            if offset > buf_bytes - DIR_INFO_NAME || !offset.is_multiple_of(8) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid directory record",
                ));
            }
            // SAFETY: the fixed header fits; its UTF-16 tail is checked below.
            let (next, attributes, name_bytes, last_write_time, size, allocated, name_ptr) = unsafe {
                let record = self.buf.as_ptr().cast::<u8>().add(offset);
                let read_u32 = |at: usize| record.add(at).cast::<u32>().read_unaligned();
                let read_i64 = |at: usize| record.add(at).cast::<i64>().read_unaligned();
                (
                    read_u32(0) as usize,
                    read_u32(DIR_INFO_ATTRIBUTES),
                    read_u32(DIR_INFO_NAME_LENGTH) as usize,
                    read_i64(DIR_INFO_LAST_WRITE_TIME),
                    read_i64(DIR_INFO_END_OF_FILE) as u64,
                    read_i64(DIR_INFO_ALLOCATION_SIZE).max(0) as u64,
                    record.add(DIR_INFO_NAME).cast::<u16>(),
                )
            };
            if name_bytes % 2 != 0
                || name_bytes > buf_bytes - offset - DIR_INFO_NAME
                || next > buf_bytes - offset
                || (next != 0 && next < DIR_INFO_NAME + name_bytes)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid directory record length",
                ));
            }
            self.offset = (next != 0).then_some(offset + next);
            // SAFETY: the aligned name lies in the buffer, which remains
            // borrowed until the caller is done using the entry.
            let name = unsafe { std::slice::from_raw_parts(name_ptr, name_bytes / 2) };
            if !is_dot_entry(name) {
                return Ok(Some(RawDirEntry {
                    name,
                    attributes,
                    size,
                    allocated: Some(allocated),
                    last_write_time_ticks: if last_write_time > 0 {
                        last_write_time as u64
                    } else {
                        0
                    },
                }));
            }
        }
    }
}

/// Join a directory and a raw UTF-16 child name from [`for_each_dir_entry`].
pub fn join_wide(dir: &Path, name: &[u16]) -> std::path::PathBuf {
    use std::os::windows::ffi::OsStringExt;
    dir.join(std::ffi::OsString::from_wide(name))
}

/// `true` when the volume rejected POSIX-semantics deletion (FAT32/exFAT,
/// network shares, pre-1709 Windows). Callers stop trying it for the run.
pub fn is_posix_delete_unsupported(err: &io::Error) -> bool {
    const ERROR_INVALID_FUNCTION: i32 = 1;
    const ERROR_NOT_SUPPORTED: i32 = 50;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    matches!(
        err.raw_os_error(),
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER)
    )
}

/// Query Win32 file attributes in a single `GetFileAttributesW` syscall (no handle).
pub fn file_attributes(path: &Path) -> io::Result<u32> {
    with_wide_path_nul(path, |wide| {
        // SAFETY: `wide` is a NUL-terminated UTF-16 buffer alive for the call.
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            Err(io::Error::last_os_error())
        } else {
            Ok(attrs)
        }
    })
}

/// Query Win32 file attributes and byte length in a single `GetFileAttributesExW`
/// syscall (no handle open/close).
pub fn file_attributes_and_size(path: &Path) -> io::Result<(u32, u64)> {
    with_wide_path_nul(path, |wide| {
        // SAFETY: an all-zero WIN32_FILE_ATTRIBUTE_DATA is a valid bit pattern.
        let mut data: Win32FileAttributeData = unsafe { std::mem::zeroed() };
        // SAFETY: `wide` is NUL-terminated and `data` is a valid out-buffer.
        let ok = unsafe {
            GetFileAttributesExW(
                wide.as_ptr(),
                GET_FILE_EX_INFO_STANDARD,
                &mut data as *mut _ as *mut c_void,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            let size = (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow);
            Ok((data.dwFileAttributes, size))
        }
    })
}

pub fn is_reparse_point(path: &Path) -> io::Result<bool> {
    Ok((file_attributes(path)? & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
}

/// Force-delete a file (or empty directory / symlink / junction) using POSIX
/// semantics, bypassing readonly attributes and tolerating other open
/// handles.
///
/// Returns `Err` if the runtime does not support `FileDispositionInfoEx`
/// (pre-Win10 1709) or if the file does not exist. Callers should treat
/// any error as "POSIX delete unavailable; try other strategies".
///
/// Directories must already be empty (`ERROR_DIR_NOT_EMPTY` otherwise).
/// Typical scenarios where the standard `remove_file` path fails but this
/// succeeds:
///
/// * the file is still open in another process that *did* grant
///   `FILE_SHARE_DELETE` (common for indexers and scanners): POSIX semantics
///   unlink the name immediately instead of leaving a delete-pending entry
///   that keeps the parent directory non-empty;
/// * the readonly attribute is set on a file inside a non-writable directory
///   so `set_writable` itself fails.
///
/// It does **not** help when another process holds the file open without
/// `FILE_SHARE_DELETE`: opening for `DELETE` then fails with a sharing
/// violation, exactly like `remove_file`.
///
/// `FILE_DISPOSITION_FLAG_POSIX_SEMANTICS` removes the directory entry
/// immediately. Other open handles keep working on a "ghost" file until
/// they close.
pub fn force_delete(path: &Path) -> io::Result<()> {
    let wide = to_wide(path);

    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            // OPEN_REPARSE_POINT: act on the link itself, never its target.
            // BACKUP_SEMANTICS: needed to open (empty) directories at all.
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `handle` was just opened and is owned by nobody else; the
    // OwnedHandle closes it whatever the outcome.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle as _) };
    delete_posix(&handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> std::path::PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("zap-winapi-test-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(status.status.success());
    }

    fn wide_name(name: &str) -> Vec<u16> {
        std::ffi::OsStr::new(name).encode_wide().collect()
    }

    #[test]
    fn dir_handle_lists_children_like_find_first_file() {
        let dir = temp_dir();
        fs::write(dir.join("a.txt"), b"12345").unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join("sub").join("inner.txt"), b"x").unwrap();

        let collect = |handle: &DirHandle| {
            let mut entries = Vec::new();
            handle
                .for_each_entry(|e| {
                    entries.push((String::from_utf16_lossy(e.name), e.is_dir(), e.size))
                })
                .unwrap();
            entries.sort();
            entries
        };
        let root = DirHandle::open(&dir).unwrap();
        let entries = collect(&root);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], ("a.txt".to_owned(), false, 5));
        assert_eq!(entries[1].0, "sub");
        assert!(entries[1].1);

        let sub = root.open_child(&wide_name("sub")).unwrap();
        assert_eq!(collect(&sub), vec![("inner.txt".to_owned(), false, 1)]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_through_parent_handle_ignores_a_junction_swapped_in_later() {
        // The residual race of path-based deletion: the directory is
        // listed, then replaced by a junction to a victim tree holding a
        // file of the same name. Deleting relative to the handle must hit
        // the original directory, never the victim.
        let dir = temp_dir();
        let listed = dir.join("listed");
        let victim = dir.join("victim");
        fs::create_dir(&listed).unwrap();
        fs::create_dir(&victim).unwrap();
        fs::write(listed.join("same.txt"), b"tree").unwrap();
        fs::write(victim.join("same.txt"), b"PRECIOUS").unwrap();

        let handle = DirHandle::open(&listed).unwrap();
        let moved = dir.join("moved-away");
        fs::rename(&listed, &moved).unwrap();
        junction(&listed, &victim);

        let entry = handle
            .open_entry(&wide_name("same.txt"), ACCESS_DELETE, false)
            .unwrap();
        delete_posix(&entry)
            .or_else(|_| delete_legacy(&entry))
            .unwrap();
        drop(entry);

        assert_eq!(fs::read(victim.join("same.txt")).unwrap(), b"PRECIOUS");
        assert!(!moved.join("same.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_in_place_stays_in_the_same_directory() {
        let dir = temp_dir();
        fs::write(dir.join("old.txt"), b"x").unwrap();
        let parent = DirHandle::open(&dir).unwrap();
        let entry = parent
            .open_entry(&wide_name("old.txt"), ACCESS_DELETE, false)
            .unwrap();
        let name = format!("renamed-{}", std::process::id());
        let result = rename_in_place(&entry, &wide_name(&name));
        drop(entry);
        let elsewhere = std::env::current_dir().unwrap().join(&name);
        let moved = elsewhere.exists();
        if moved {
            fs::remove_file(&elsewhere).unwrap();
        }
        assert!(!moved, "moved to the current directory");
        result.unwrap();
        assert!(dir.join(&name).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_root_behind_a_swapped_ancestor_is_refused() {
        let dir = temp_dir();
        let work = dir.join("work");
        fs::create_dir_all(work.join("target")).unwrap();
        fs::create_dir_all(dir.join("victim").join("target")).unwrap();
        let validated = fs::canonicalize(work.join("target")).unwrap();
        let open = || DirHandle::open(&work.join("target")).unwrap();
        open().ensure_validated(Some(&validated)).unwrap();
        fs::rename(&work, dir.join("moved")).unwrap();
        junction(&work, &dir.join("victim"));
        let err = open().ensure_validated(Some(&validated)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bulk_unlink_removes_the_name_despite_a_sharing_reader() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp_dir();
        let file = dir.join("held.txt");
        fs::write(&file, b"x").unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(&file)
            .unwrap();
        let parent = DirHandle::open(&dir).unwrap();
        crate::tree_delete::EntryRemover::new(Default::default(), false)
            .unlink_any(&parent, &wide_name("held.txt"))
            .unwrap();
        let left = fs::read_dir(&dir).unwrap().count();
        drop(reader);
        drop(parent);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(left, 0, "reported deleted while the name still exists");
    }

    #[test]
    fn open_entry_refuses_an_entry_that_changed_type() {
        let dir = temp_dir();
        fs::create_dir(dir.join("was-a-file")).unwrap();
        fs::write(dir.join("was-a-dir"), b"x").unwrap();
        let handle = DirHandle::open(&dir).unwrap();
        assert!(handle
            .open_entry(&wide_name("was-a-file"), ACCESS_DELETE, false)
            .is_err());
        assert!(handle
            .open_entry(&wide_name("was-a-dir"), ACCESS_DELETE, true)
            .is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn readonly_entry_is_deleted_after_clearing_the_attribute() {
        let dir = temp_dir();
        let file = dir.join("ro.txt");
        fs::write(&file, b"x").unwrap();
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();

        let handle = DirHandle::open(&dir).unwrap();
        let entry = handle
            .open_entry(
                &wide_name("ro.txt"),
                ACCESS_DELETE | ACCESS_WRITE_ATTRIBUTES,
                false,
            )
            .unwrap();
        // The legacy path used on FAT/exFAT/network volumes.
        assert!(delete_legacy(&entry).is_err());
        assert!(clear_readonly(&entry).unwrap());
        delete_legacy(&entry).unwrap();
        drop(entry);
        assert!(!file.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_handle_refuses_to_traverse_junctions() {
        let dir = temp_dir();
        let target = dir.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep.txt"), b"x").unwrap();
        let tree = dir.join("tree");
        fs::create_dir(&tree).unwrap();
        junction(&tree.join("link"), &target);
        junction(&dir.join("root-link"), &target);

        let err = DirHandle::open(&dir.join("root-link"))
            .err()
            .expect("root junction");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let parent = DirHandle::open(&tree).unwrap();
        let err = parent
            .open_child(&wide_name("link"))
            .err()
            .expect("child junction");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = parent
            .open_child(&wide_name("missing"))
            .err()
            .expect("missing");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filetime_conversion_and_dir_listing_mtime_match_metadata() {
        assert_eq!(filetime_ticks_to_system_time(0), None);
        assert_eq!(filetime_i64_to_system_time(0), None);
        assert_eq!(filetime_i64_to_system_time(-1), None);
        assert_eq!(
            filetime_ticks_to_system_time(WINDOWS_TO_UNIX_EPOCH_TICKS),
            Some(std::time::UNIX_EPOCH)
        );
        assert_eq!(
            filetime_ticks_to_system_time(
                WINDOWS_TO_UNIX_EPOCH_TICKS + 123 * FILETIME_TICKS_PER_SEC + 45
            ),
            Some(std::time::UNIX_EPOCH + std::time::Duration::new(123, 4500))
        );
        assert_eq!(
            filetime_ticks_to_system_time(WINDOWS_TO_UNIX_EPOCH_TICKS - FILETIME_TICKS_PER_SEC),
            Some(std::time::UNIX_EPOCH - std::time::Duration::from_secs(1))
        );

        let dir = temp_dir();
        let file = dir.join("mtime.txt");
        fs::write(&file, b"hello").unwrap();
        let expected = fs::metadata(&file).unwrap().modified().unwrap();

        let mut from_find = None;
        for_each_dir_entry(&dir, |entry| {
            if String::from_utf16_lossy(entry.name) == "mtime.txt" {
                from_find = entry.modified_time();
            }
        })
        .unwrap();
        assert_eq!(from_find, Some(expected));

        let mut from_handle = None;
        let handle = DirHandle::open(&dir).unwrap();
        handle
            .for_each_entry(|entry| {
                if String::from_utf16_lossy(entry.name) == "mtime.txt" {
                    from_handle = entry.modified_time();
                }
            })
            .unwrap();
        assert_eq!(from_handle, Some(expected));
        let _ = fs::remove_dir_all(&dir);
    }
}
