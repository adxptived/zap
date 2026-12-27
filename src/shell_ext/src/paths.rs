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
    selection::parse_hdrop(buf, |_| None)
}

/// Borrow spans for validation, cloning individual bytes only for this public
/// raw-data helper. The live COM path converts directly from the borrowed input.
pub fn parse_hdrop_ansi_bytes(buf: &[u8]) -> Option<Vec<Vec<u8>>> {
    let (wide, spans) = selection::hdrop_entries(buf).ok()?;
    (!wide).then(|| spans.into_iter().map(<[u8]>::to_vec).collect())
}

#[path = "selection.rs"]
pub mod selection;
/// Check whether a complete serialized PIDL starts at this offset.
pub fn pidl_within_buf(buf: &[u8], offset: usize) -> bool {
    selection::pidl_within_buf(buf, offset)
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
        // Only consider names emitted below, not arbitrary invoke-*.paths
        // files that may live next to a handoff.
        let Some((pid, seq)) = name
            .strip_prefix("invoke-")
            .and_then(|n| n.strip_suffix(".paths"))
            .and_then(|n| n.split_once('-'))
            .and_then(|(p, s)| Some((p.parse::<u32>().ok()?, s.parse::<u64>().ok()?)))
        else {
            continue;
        };
        if name != format!("invoke-{pid}-{seq}.paths") {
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
    // Recheck for callers other than IShellExtInit before touching disk.
    if !selection::within_budget(paths) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid or oversized shell selection",
        ));
    }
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

#[cfg(any(windows, test))]
use selection::Rejection::{self, Invalid, TooLarge};

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum Format {
    Drop,
    IdList,
    ItemArray,
}

/// Only a genuinely absent format permits an alternative representation.
/// A present but partial, malformed or oversized selection is terminal.
#[cfg(any(windows, test))]
fn choose_selection(
    mut read: impl FnMut(Format) -> Result<Option<Vec<PathBuf>>, Rejection>,
) -> Result<Vec<PathBuf>, Rejection> {
    for format in [Format::Drop, Format::IdList, Format::ItemArray] {
        if let Some(paths) = read(format)? {
            if !selection::complete(&paths, paths.len()) {
                return Err(Invalid);
            }
            return Ok(filter_and_dedup(paths));
        }
    }
    Err(Invalid)
}

/// Reject before calling GetItemAt or reserving a slot for an unchecked count.
/// A failed element cannot silently turn into a smaller destructive operation.
#[cfg(any(windows, test))]
fn collect_items(
    count: u32,
    mut get: impl FnMut(u32) -> Result<PathBuf, Rejection>,
) -> Result<Vec<PathBuf>, Rejection> {
    if count == 0 {
        return Err(Invalid);
    }
    if count as usize > selection::MAX_INPUT_PATHS {
        return Err(TooLarge);
    }
    let mut budget = selection::Budget::default();
    let mut paths = Vec::with_capacity(count as usize);
    for index in 0..count {
        let path = get(index)?;
        budget.add_path(&path).ok_or(TooLarge)?;
        paths.push(path);
    }
    Ok(paths)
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
    const MB_ERR_INVALID_CHARS: u32 = 8;
    const DV_E_FORMATETC: Hresult = 0x8004_0064u32 as i32;
    const DV_E_TYMED: Hresult = 0x8004_0069u32 as i32;
    const DV_E_CLIPFORMAT: Hresult = 0x8004_006au32 as i32;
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
        fn SHGetPathFromIDListEx(pidl: Ptr, path: *mut u16, capacity: u32, flags: u32) -> i32;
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
        // SAFETY: Output buffer has exact size returned by MultiByteToWideChar.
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

    unsafe fn medium_paths(
        data_obj: Ptr,
        format: u16,
        parse: impl FnOnce(&[u8]) -> Result<Vec<PathBuf>, Rejection>,
    ) -> Result<Option<Vec<PathBuf>>, Rejection> {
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
        if matches!(hr, DV_E_FORMATETC | DV_E_TYMED | DV_E_CLIPFORMAT) {
            return Ok(None);
        }
        if hr < 0 {
            return Err(Invalid);
        }
        let result = if hr != 0 || medium.tymed != TYMED_HGLOBAL || medium.union_ptr.is_null() {
            Err(Invalid)
        } else {
            let size = GlobalSize(medium.union_ptr);
            if size > selection::MAX_MEDIUM_BYTES {
                Err(TooLarge)
            } else if size == 0 {
                Err(Invalid)
            } else {
                let ptr = GlobalLock(medium.union_ptr) as *const u8;
                if ptr.is_null() {
                    Err(Invalid)
                } else {
                    let parsed = parse(std::slice::from_raw_parts(ptr, size)).map(Some);
                    GlobalUnlock(medium.union_ptr);
                    parsed
                }
            }
        };
        ReleaseStgMedium(&mut medium);
        result
    }

    unsafe fn parse_cida_paths(buf: &[u8]) -> Result<Vec<PathBuf>, Rejection> {
        // Do not allocate the scratch path until even the last PIDL validates.
        selection::cida_count(buf)?;
        let mut wide = Vec::new();
        let mut budget = selection::Budget::default();
        let mut rejection = Invalid;
        let paths = selection::resolve_cida(buf, |parent, child| {
            wide.resize(selection::MAX_PATH_UNITS + 1, 0u16);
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
            if budget.add_units(len).is_none() {
                rejection = TooLarge;
                return None;
            }
            Some(PathBuf::from(OsString::from_wide(&wide[..len])))
        });
        paths.ok_or(rejection)
    }

    unsafe fn shell_item_array_paths(data_obj: Ptr) -> Result<Vec<PathBuf>, Rejection> {
        let mut array: Ptr = std::ptr::null_mut();
        let hr = SHCreateShellItemArrayFromDataObject(data_obj, &IID_ISHELL_ITEM_ARRAY, &mut array);
        if hr < 0 || array.is_null() {
            return Err(Invalid);
        }

        let arr_vtbl = *(array as *const *const usize);
        let arr_release: unsafe extern "system" fn(Ptr) -> u32 =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(2));
        let get_count: unsafe extern "system" fn(Ptr, *mut u32) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(7));
        let get_item_at: unsafe extern "system" fn(Ptr, u32, *mut Ptr) -> Hresult =
            std::mem::transmute_copy::<usize, _>(&*arr_vtbl.add(8));

        let mut count: u32 = 0;
        let result = if get_count(array, &mut count) != 0 {
            Err(Invalid)
        } else {
            collect_items(count, |idx| {
                let mut item: Ptr = std::ptr::null_mut();
                if get_item_at(array, idx, &mut item) != 0 || item.is_null() {
                    return Err(Invalid);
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
                let path = if get_display_name(item, SIGDN_FILESYSPATH, &mut pwstr) == 0
                    && !pwstr.is_null()
                {
                    // A successful GetDisplayName supplies a NUL-terminated
                    // COM string. Never scan or allocate beyond our path cap.
                    let len = (0..=selection::MAX_PATH_UNITS).find(|&n| *pwstr.add(n) == 0);
                    let path = len.filter(|n| *n != 0).map(|n| {
                        let slice = std::slice::from_raw_parts(pwstr, n);
                        PathBuf::from(OsString::from_wide(slice))
                    });
                    CoTaskMemFree(pwstr as Ptr);
                    path
                } else {
                    None
                };
                item_release(item);
                path.ok_or(Invalid)
            })
        };
        arr_release(array);
        result
    }

    /// Extract all filesystem paths from an `IDataObject`.
    ///
    /// # Safety
    /// `data_obj` must be null or a valid `IDataObject` COM pointer on the current thread.
    pub unsafe fn extract_paths_from_data_object(data_obj: Ptr) -> Result<Vec<PathBuf>, Rejection> {
        if data_obj.is_null() {
            return Ok(Vec::new());
        }
        choose_selection(|format| match format {
            Format::Drop => medium_paths(data_obj, CF_HDROP, |buf| {
                selection::parse_hdrop_checked(buf, ansi_bytes_to_path)
            }),
            Format::IdList => {
                let format = RegisterClipboardFormatW(CFSTR_SHELLIDLIST_W.as_ptr());
                if format == 0 {
                    return Err(Invalid);
                }
                medium_paths(data_obj, format, |buf| parse_cida_paths(buf))
            }
            Format::ItemArray => shell_item_array_paths(data_obj).map(Some),
        })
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
    fn hdrop_preflights_count_and_terminators_before_decoding() {
        use selection::*;
        for count in [MAX_INPUT_PATHS, MAX_INPUT_PATHS + 1, 1_000_000] {
            for wide in [false, true] {
                let (unit, zero): (&[u8], &[u8]) = if wide {
                    (&[b'x', 0, 0, 0], &[0, 0])
                } else {
                    (b"x\0", b"\0")
                };
                let mut packet = build_hdrop(20, i32::from(wide), &unit.repeat(count));
                packet.extend(zero);
                let mut decoded = 0;
                let result = parse_hdrop_checked(&packet, |_| {
                    decoded += 1;
                    Some(PathBuf::from("x"))
                });
                if count == MAX_INPUT_PATHS {
                    assert_eq!(result.unwrap().len(), count);
                    assert_eq!(decoded, if wide { 0 } else { count });
                } else {
                    assert_eq!(result, Err(TooLarge));
                    assert_eq!(decoded, 0);
                }
            }
        }
        let truncated = build_hdrop(20, 0, b"first\0second\0");
        assert_eq!(
            parse_hdrop_checked(&truncated, |_| panic!("truncated list decoded")),
            Err(Invalid)
        );
        let unaligned = build_hdrop(21, 1, &[0, b'x', 0, 0, 0, 0, 0]);
        assert_eq!(hdrop_entries(&unaligned), Err(Invalid));
        assert_eq!(hdrop_entries(&vec![0; MAX_MEDIUM_BYTES + 1]), Err(TooLarge));
        let raw = build_hdrop(20, 0, &vec![b'a'; MAX_PATH_UNITS * 4 + 1]);
        assert_eq!(
            parse_hdrop_checked(&raw, |_| panic!("overlong ANSI decoded")),
            Err(Invalid)
        );
    }

    #[test]
    fn hdrop_wide_limits_count_units_not_unicode_scalars_or_nul_padding() {
        use selection::*;
        let pair = "🤖"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let mut packet = build_hdrop(20, 1, &pair.repeat(MAX_PATH_UNITS / 2));
        packet.extend([b'x', 0, 0, 0, 0, 0]);
        assert_eq!(parse_hdrop_wide(&packet).unwrap().len(), 1);
        packet.truncate(packet.len() - 4);
        packet.extend([b'y', 0, 0, 0, 0, 0]);
        assert_eq!(hdrop_entries(&packet), Err(Invalid));

        // MAX_INPUT_PATHS × 256 UTF-16 code units = exact MAX_INPUT_BYTES, excluding delimiters.
        let units_per_path = selection::MAX_INPUT_BYTES / 2 / MAX_INPUT_PATHS;
        let mut path = [b'a', 0].repeat(units_per_path);
        path.extend([0, 0]);
        let mut packet = build_hdrop(20, 1, &path.repeat(MAX_INPUT_PATHS));
        packet.extend([0, 0]);
        assert_eq!(hdrop_entries(&packet).unwrap().1.len(), MAX_INPUT_PATHS);
        packet.truncate(packet.len() - 4);
        packet.extend([b'x', 0, 0, 0, 0, 0]);
        assert_eq!(hdrop_entries(&packet), Err(TooLarge));
        assert_eq!(Budget::default().add_units(usize::MAX), None);
    }

    #[test]
    fn item_array_rejects_huge_count_before_reservation_or_lookup() {
        use selection::MAX_INPUT_PATHS;
        for count in [0, MAX_INPUT_PATHS as u32 + 1, 1_000_000, u32::MAX] {
            assert_eq!(
                collect_items(count, |_| panic!("unexpected GetItemAt")),
                Err(if count == 0 { Invalid } else { TooLarge })
            );
        }
        let items = collect_items(MAX_INPUT_PATHS as u32, |idx| {
            Ok(PathBuf::from(idx.to_string()))
        })
        .unwrap();
        assert_eq!(items.len(), MAX_INPUT_PATHS);
        let mut called = 0;
        let invalid = collect_items(100, |idx| {
            called += 1;
            if idx == 2 {
                Err(Invalid)
            } else {
                Ok(PathBuf::from("p"))
            }
        });
        assert_eq!(invalid, Err(Invalid));
        assert_eq!(called, 3);
        let huge = "x".repeat(2 * selection::MAX_PATH_UNITS + 1);
        assert_eq!(
            collect_items(1, |_| Ok(PathBuf::from(&huge))),
            Err(TooLarge)
        );
    }

    #[test]
    fn available_but_invalid_medium_never_uses_an_alternative_subset() {
        let good = std::env::temp_dir().join("synthetic.txt");
        for reason in [Invalid, TooLarge] {
            for problem in [Format::Drop, Format::IdList] {
                let result = choose_selection(|format| match format {
                    Format::Drop if problem == Format::IdList => Ok(None),
                    _ if format == problem => Err(reason),
                    _ => panic!("rejected medium followed by a fallback"),
                });
                assert_eq!(result, Err(reason));
            }
        }
        let relative = choose_selection(|format| {
            assert_eq!(format, Format::Drop);
            Ok(Some(vec![good.clone(), PathBuf::from("relative")]))
        });
        assert_eq!(relative, Err(Invalid));
        let fallback = choose_selection(|format| match format {
            Format::Drop | Format::IdList => Ok(None),
            Format::ItemArray => Ok(Some(vec![good.clone(), good.clone()])),
        });
        assert_eq!(fallback, Ok(vec![good]));
    }

    #[test]
    fn oversized_handoff_is_rejected_before_creating_directory_or_deduplication() {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("zap-no-handoff-{}-{nonce}", std::process::id()));
        assert!(!root.exists());
        let repeats = vec![root.join("same"); selection::MAX_INPUT_PATHS + 1];
        assert!(!selection::complete(&repeats, repeats.len()));
        let err = write_invocation_file_in(&root, &repeats).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!root.exists());
        assert!(!selection::within_budget(&[PathBuf::from("a\0b")]));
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
        let now = SystemTime::now();
        let nonce = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("zap-shellext-inv-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = dir.join("invoke-42-3.paths");
        let fresh = dir.join("invoke-42-4.paths");
        let unrelated = dir.join("invoke-personal.paths");
        let padded = dir.join("invoke-0042-3.paths");
        for path in [&old, &unrelated, &padded] {
            let mut fh = fs::File::create_new(path).unwrap();
            fh.write_all(b"old fixture").unwrap();
            fh.set_modified(now - Duration::from_secs(7200)).unwrap();
        }
        fs::write(&fresh, b"fresh fixture").unwrap();
        let file =
            write_invocation_file_in(&dir, &[PathBuf::from("alpha.txt"), PathBuf::from("beta")])
                .unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(!old.exists());
        assert_eq!(fs::read(fresh).unwrap(), b"fresh fixture");
        for path in [unrelated, padded] {
            assert_eq!(fs::read(path).unwrap(), b"old fixture");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
