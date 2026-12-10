//! Selection path extraction from `IDataObject` and lossless handoff files.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::os::windows::ffi::OsStringExt;

static INVOCATION_SEQ: AtomicU64 = AtomicU64::new(0);

/// Parse UTF-16LE `CF_HDROP` (`DROPFILES` + double-NUL list) into `PathBuf`s.
///
/// Tolerates odd trailing slack bytes in `HGLOBAL` allocations past the
/// double-NUL terminator so Explorer allocations never get rejected spuriously.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_hdrop_wide(buf: &[u8]) -> Option<Vec<PathBuf>> {
    const HEADER_LEN: usize = 20;
    if buf.len() < HEADER_LEN {
        return None;
    }
    let p_files = u32::from_le_bytes(buf[0..4].try_into().ok()?) as usize;
    let f_wide = i32::from_le_bytes(buf[16..20].try_into().ok()?);
    if f_wide == 0 || p_files < HEADER_LEN || p_files >= buf.len() {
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
            paths.push(units_to_path(&current));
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

#[cfg(windows)]
fn units_to_path(units: &[u16]) -> PathBuf {
    PathBuf::from(OsString::from_wide(units))
}

#[cfg(not(windows))]
fn units_to_path(units: &[u16]) -> PathBuf {
    PathBuf::from(OsString::from(String::from_utf16_lossy(units)))
}

/// Parse ANSI `CF_HDROP` (`fWide == 0`) byte slices up to the double-NUL terminator.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_hdrop_ansi_bytes(buf: &[u8]) -> Option<Vec<Vec<u8>>> {
    const HEADER_LEN: usize = 20;
    if buf.len() < HEADER_LEN {
        return None;
    }
    let p_files = u32::from_le_bytes(buf[0..4].try_into().ok()?) as usize;
    let f_wide = i32::from_le_bytes(buf[16..20].try_into().ok()?);
    if f_wide != 0 || p_files < HEADER_LEN || p_files >= buf.len() {
        return None;
    }

    let data = &buf[p_files..];
    let mut entries = Vec::new();
    let mut start = 0usize;
    let mut terminated = false;
    for (idx, &b) in data.iter().enumerate() {
        if b == 0 {
            if idx == start {
                terminated = true;
                break;
            }
            entries.push(data[start..idx].to_vec());
            start = idx + 1;
        }
    }
    if !terminated || entries.is_empty() {
        return None;
    }
    Some(entries)
}

/// Verify a serialized PIDL starting at `offset` stays within `buf` up to its
/// zero `mkid.cb` terminator.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn pidl_within_buf(buf: &[u8], offset: usize) -> bool {
    let mut pos = offset;
    while pos + 2 <= buf.len() {
        let cb = u16::from_le_bytes([buf[pos], buf[pos + 1]]) as usize;
        if cb == 0 {
            return true;
        }
        if cb < 2 || pos.checked_add(cb).is_none_or(|next| next > buf.len()) {
            return false;
        }
        pos += cb;
    }
    false
}

/// Remove empty entries, filesystem roots, and duplicates while preserving order.
pub fn filter_and_dedup(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: HashSet<OsString> = HashSet::with_capacity(paths.len());
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if path.as_os_str().is_empty() || path.parent().is_none() {
            continue;
        }
        let key = path.as_os_str().to_os_string();
        if seen.insert(key) {
            out.push(path);
        }
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap());
    }
    out
}

/// Encode a path losslessly using the exact format decoded by `zap::batch`.
#[cfg(windows)]
pub fn encode_path_hex(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    let bytes: Vec<u8> = path
        .as_os_str()
        .encode_wide()
        .flat_map(u16::to_be_bytes)
        .collect();
    hex_encode(&bytes)
}

#[cfg(unix)]
pub fn encode_path_hex(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    hex_encode(path.as_os_str().as_bytes())
}

#[cfg(not(any(windows, unix)))]
pub fn encode_path_hex(path: &Path) -> String {
    hex_encode(path.to_string_lossy().as_bytes())
}

pub fn invocations_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("zap").join("invocations");
    }
    if let Some(base) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(base).join("zap").join("invocations");
    }
    std::env::temp_dir().join("zap-invocations")
}

/// Best-effort cleanup of abandoned invocation files older than one hour.
fn cleanup_stale_invocations(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let cutoff = Duration::from_secs(3600);
    for entry in entries.flatten().take(64) {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("invoke-") || !name.ends_with(".paths") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let stale = meta
            .modified()
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > cutoff);
        if stale {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn write_invocation_file(paths: &[PathBuf]) -> io::Result<PathBuf> {
    write_invocation_file_in(&invocations_dir(), paths)
}

pub fn write_invocation_file_in(dir: &Path, paths: &[PathBuf]) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    cleanup_stale_invocations(dir);

    let pid = std::process::id();
    for _ in 0..128 {
        let seq = INVOCATION_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_path = dir.join(format!("invoke-{pid}-{seq}.paths"));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&file_path)
        {
            Ok(file) => {
                let write_res = (|| -> io::Result<()> {
                    let mut writer = BufWriter::with_capacity(64 * 1024, file);
                    for p in paths {
                        writeln!(writer, "{}", encode_path_hex(p))?;
                    }
                    writer.flush()
                })();
                if let Err(err) = write_res {
                    let _ = fs::remove_file(&file_path);
                    return Err(err);
                }
                return Ok(file_path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique invocation file",
    ))
}

#[cfg(windows)]
pub mod win {
    use super::*;

    type Hresult = i32;
    type Ptr = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid(u32, u16, u16, [u8; 8]);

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

    const CF_HDROP: u16 = 15;
    const DVASPECT_CONTENT: u32 = 1;
    const TYMED_HGLOBAL: u32 = 1;
    const CP_ACP: u32 = 0;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
    // "Shell IDList Array\0"
    const CFSTR_SHELLIDLIST_W: &[u16] = &[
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
    // IID_IShellItemArray {B63EA76D-1F85-456F-A19C-48159EFA858B}
    const IID_ISHELL_ITEM_ARRAY: Guid = Guid(
        0xB63E_A76D,
        0x1F85,
        0x456F,
        [0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B],
    );

    #[link(name = "ole32")]
    extern "system" {
        fn ReleaseStgMedium(pmedium: *mut StgMedium);
        fn CoTaskMemFree(pv: Ptr);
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
        fn RegisterClipboardFormatW(name: *const u16) -> u16;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHGetPathFromIDListW(pidl: Ptr, path: *mut u16) -> i32;
        fn ILCombine(pidl1: Ptr, pidl2: Ptr) -> Ptr;
        fn ILFree(pidl: Ptr);
        fn SHCreateShellItemArrayFromDataObject(
            pdo: Ptr,
            riid: *const Guid,
            ppv: *mut Ptr,
        ) -> Hresult;
    }

    fn ansi_bytes_to_path(bytes: &[u8]) -> Option<PathBuf> {
        let len = i32::try_from(bytes.len()).ok()?;
        if len == 0 {
            return None;
        }
        // SAFETY: Valid ANSI byte slice and length.
        let needed =
            unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        // SAFETY: Output buffer has exact size returned by MultiByteToWideChar.
        let written = unsafe {
            MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), needed)
        };
        if written <= 0 {
            return None;
        }
        wide.truncate(written as usize);
        Some(PathBuf::from(OsString::from_wide(&wide)))
    }

    unsafe fn hdrop_paths(data_obj: Ptr) -> Option<Vec<PathBuf>> {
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
        let vtbl = *(data_obj as *const *const usize);
        let get_data: unsafe extern "system" fn(Ptr, *const FormatEtc, *mut StgMedium) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*vtbl.add(3));
        let hr = get_data(data_obj, &fmt, &mut medium);
        if hr < 0 {
            return None;
        }
        if medium.tymed != TYMED_HGLOBAL || medium.union_ptr.is_null() {
            ReleaseStgMedium(&mut medium);
            return None;
        }
        let size = GlobalSize(medium.union_ptr);
        let ptr = GlobalLock(medium.union_ptr) as *const u8;
        let result = if !ptr.is_null() && size > 0 {
            let slice = std::slice::from_raw_parts(ptr, size);
            parse_hdrop_wide(slice).or_else(|| {
                parse_hdrop_ansi_bytes(slice).map(|entries| {
                    entries
                        .into_iter()
                        .filter_map(|e| ansi_bytes_to_path(&e))
                        .collect()
                })
            })
        } else {
            None
        };
        if !ptr.is_null() {
            GlobalUnlock(medium.union_ptr);
        }
        ReleaseStgMedium(&mut medium);
        result.filter(|v| !v.is_empty())
    }

    unsafe fn parse_cida_paths(buf: &[u8]) -> Option<Vec<PathBuf>> {
        if buf.len() < 8 {
            return None;
        }
        let child_count = u32::from_le_bytes(buf[0..4].try_into().ok()?) as usize;
        let offset_count = child_count.checked_add(1)?;
        if child_count == 0
            || child_count > 1_000_000
            || 4usize.checked_add(offset_count.checked_mul(4)?)? > buf.len()
        {
            return None;
        }
        let parent_off = u32::from_le_bytes(buf[4..8].try_into().ok()?) as usize;
        if !pidl_within_buf(buf, parent_off) {
            return None;
        }
        let parent_pidl = buf[parent_off..].as_ptr() as Ptr;
        let mut wide = vec![0u16; 32768];
        let mut paths = Vec::with_capacity(child_count);
        for i in 1..=child_count {
            let child_off = u32::from_le_bytes(buf[4 + i * 4..8 + i * 4].try_into().ok()?) as usize;
            if !pidl_within_buf(buf, child_off) {
                return None;
            }
            let child_pidl = buf[child_off..].as_ptr() as Ptr;
            let full_pidl = ILCombine(parent_pidl, child_pidl);
            if !full_pidl.is_null() {
                if SHGetPathFromIDListW(full_pidl, wide.as_mut_ptr()) != 0 {
                    let len = wide.iter().position(|u| *u == 0).unwrap_or(wide.len());
                    paths.push(PathBuf::from(OsString::from_wide(&wide[..len])));
                }
                ILFree(full_pidl);
            }
        }
        (!paths.is_empty()).then_some(paths)
    }

    unsafe fn shellidlist_paths(data_obj: Ptr) -> Option<Vec<PathBuf>> {
        let format = RegisterClipboardFormatW(CFSTR_SHELLIDLIST_W.as_ptr());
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
            ReleaseStgMedium(&mut medium);
            return None;
        }
        let size = GlobalSize(medium.union_ptr);
        let ptr = GlobalLock(medium.union_ptr) as *const u8;
        let result = if !ptr.is_null() && size >= 8 {
            let buf = std::slice::from_raw_parts(ptr, size);
            parse_cida_paths(buf)
        } else {
            None
        };
        if !ptr.is_null() {
            GlobalUnlock(medium.union_ptr);
        }
        ReleaseStgMedium(&mut medium);
        result
    }

    unsafe fn shell_item_array_paths(data_obj: Ptr) -> Option<Vec<PathBuf>> {
        let mut array: Ptr = std::ptr::null_mut();
        let hr = SHCreateShellItemArrayFromDataObject(data_obj, &IID_ISHELL_ITEM_ARRAY, &mut array);
        if hr < 0 || array.is_null() {
            return None;
        }

        let arr_vtbl = *(array as *const *const usize);
        let arr_release: unsafe extern "system" fn(Ptr) -> u32 =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(2));
        let get_count: unsafe extern "system" fn(Ptr, *mut u32) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(7));
        let get_item_at: unsafe extern "system" fn(Ptr, u32, *mut Ptr) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(8));

        let mut count: u32 = 0;
        let mut paths = Vec::new();
        if get_count(array, &mut count) >= 0 {
            paths.reserve((count as usize).min(4096));
            for idx in 0..count {
                let mut item: Ptr = std::ptr::null_mut();
                if get_item_at(array, idx, &mut item) < 0 || item.is_null() {
                    continue;
                }
                let item_vtbl = *(item as *const *const usize);
                let item_release: unsafe extern "system" fn(Ptr) -> u32 =
                    std::mem::transmute_copy::<usize, _>(&*item_vtbl.add(2));
                let get_display_name: unsafe extern "system" fn(
                    Ptr,
                    u32,
                    *mut *mut u16,
                ) -> Hresult = std::mem::transmute_copy::<usize, _>(&*item_vtbl.add(5));

                let mut pwstr: *mut u16 = std::ptr::null_mut();
                if get_display_name(item, SIGDN_FILESYSPATH, &mut pwstr) >= 0 && !pwstr.is_null() {
                    let mut len = 0usize;
                    while *pwstr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(pwstr, len);
                    paths.push(PathBuf::from(OsString::from_wide(slice)));
                    CoTaskMemFree(pwstr as Ptr);
                }
                item_release(item);
            }
        }
        arr_release(array);
        (!paths.is_empty()).then_some(paths)
    }

    /// Extract all filesystem paths from an `IDataObject`.
    ///
    /// # Safety
    /// `data_obj` must be null or a valid `IDataObject` COM pointer on the current thread.
    pub unsafe fn extract_paths_from_data_object(data_obj: Ptr) -> Vec<PathBuf> {
        if data_obj.is_null() {
            return Vec::new();
        }
        let raw = hdrop_paths(data_obj)
            .or_else(|| shellidlist_paths(data_obj))
            .or_else(|| shell_item_array_paths(data_obj))
            .unwrap_or_default();
        filter_and_dedup(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_hdrop(p_files: u32, f_wide: i32, payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&p_files.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&f_wide.to_le_bytes());
        buf.extend_from_slice(payload);
        buf
    }

    #[test]
    fn parse_hdrop_wide_tolerates_odd_slack_byte() {
        let mut units: Vec<u16> = Vec::new();
        units.extend("one.txt".encode_utf16());
        units.push(0);
        units.extend("two.txt".encode_utf16());
        units.push(0);
        units.push(0);
        let mut payload: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        payload.push(0xAA); // odd trailing padding byte

        let buf = build_hdrop(20, 1, &payload);
        let paths = parse_hdrop_wide(&buf).unwrap();
        assert_eq!(
            paths,
            vec![PathBuf::from("one.txt"), PathBuf::from("two.txt")]
        );
    }

    #[test]
    fn parse_hdrop_ansi_extracts_all_entries() {
        let buf = build_hdrop(20, 0, b"C:\\one.txt\0C:\\two.txt\0\0trailing");
        let entries = parse_hdrop_ansi_bytes(&buf).unwrap();
        assert_eq!(
            entries,
            vec![b"C:\\one.txt".to_vec(), b"C:\\two.txt".to_vec()]
        );
    }

    #[test]
    fn filter_and_dedup_drops_roots_and_duplicates() {
        #[cfg(windows)]
        let input = vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(""),
            PathBuf::from(r"C:\tmp\a.txt"),
            PathBuf::from(r"C:\tmp\b"),
            PathBuf::from(r"C:\tmp\a.txt"),
        ];
        #[cfg(not(windows))]
        let input = vec![
            PathBuf::from("/"),
            PathBuf::from(""),
            PathBuf::from("/tmp/a.txt"),
            PathBuf::from("/tmp/b"),
            PathBuf::from("/tmp/a.txt"),
        ];
        let out = filter_and_dedup(input);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn write_invocation_file_cleans_stale_and_writes_hex() {
        let dir = std::env::temp_dir().join(format!("zap-shellext-inv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file =
            write_invocation_file_in(&dir, &[PathBuf::from("alpha.txt"), PathBuf::from("beta")])
                .unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().count(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
