//! Selection validation shared by the in-process DLL and legacy DropTarget.
//! No shell calls or path resolution during structural validation.
use std::path::{Component, Path, PathBuf};

/// Mirror zap::batch without linking the worker into Explorer. These limits
/// apply to explicitly selected roots *before* deduplication, not descendants.
pub const MAX_INPUT_PATHS: usize = 65_536;
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PATH_UNITS: usize = 32_767;
/// Allow room for offsets, ANSI multibyte input, PIDLs and HGLOBAL slack.
/// Check GlobalSize before locking or constructing a slice in either server.
pub const MAX_MEDIUM_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    Invalid,
    TooLarge,
}

use Rejection::{Invalid, TooLarge};

pub fn valid_count(count: usize) -> bool {
    (1..=MAX_INPUT_PATHS).contains(&count)
}

#[derive(Default)]
pub struct Budget {
    count: usize,
    bytes: usize,
}

impl Budget {
    fn add_bytes(&mut self, bytes: usize) -> Option<()> {
        if self.count >= MAX_INPUT_PATHS
            || !(1..=2 * MAX_PATH_UNITS).contains(&bytes)
            || bytes > MAX_INPUT_BYTES - self.bytes
        {
            return None;
        }
        self.count += 1;
        self.bytes += bytes;
        Some(())
    }

    pub fn add_units(&mut self, units: usize) -> Option<()> {
        self.add_bytes(units.checked_mul(2)?)
    }

    pub(super) fn add_path(&mut self, path: &Path) -> Option<()> {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let len = path
                .as_os_str()
                .encode_wide()
                .take(MAX_PATH_UNITS + 1)
                .count();
            self.add_units(len)?;
        }
        #[cfg(not(windows))]
        self.add_bytes(path.as_os_str().len())?;
        (!path.as_os_str().as_encoded_bytes().contains(&0)).then_some(())
    }
}

pub fn within_budget(paths: &[PathBuf]) -> bool {
    let mut budget = Budget::default();
    valid_count(paths.len()) && paths.iter().all(|p| budget.add_path(p).is_some())
}

/// Reject a partially resolved or ambiguous shell selection as a unit. An
/// absolute path is required here (unlike the CLI, which has a known cwd).
pub fn complete(paths: &[PathBuf], expected: usize) -> bool {
    paths.len() == expected
        && within_budget(paths)
        && paths.iter().all(|p| {
            p.is_absolute()
                && p.file_name().is_some()
                && !p.components().any(|c| c == Component::ParentDir)
        })
}

/// Validate the whole list and retain only borrowed spans before any path
/// conversion. A non-zero trailing slack byte after the final NUL is legal.
pub fn hdrop_entries(buf: &[u8]) -> Result<(bool, Vec<&[u8]>), Rejection> {
    const HEADER_LEN: usize = 20;
    if buf.len() > MAX_MEDIUM_BYTES {
        return Err(TooLarge);
    }
    if buf.len() < HEADER_LEN {
        return Err(Invalid);
    }
    let offset = u32::from_le_bytes(buf[..4].try_into().map_err(|_| Invalid)?) as usize;
    let wide = i32::from_le_bytes(buf[16..20].try_into().map_err(|_| Invalid)?) != 0;
    if offset < HEADER_LEN || (wide && !offset.is_multiple_of(2)) {
        return Err(Invalid);
    }
    let data = buf.get(offset..).ok_or(Invalid)?;
    let width = if wide { 2 } else { 1 };
    // ACP can itself be UTF-8. Enforce the decoded UTF-16 limit separately.
    let max_len = MAX_PATH_UNITS * if wide { 2 } else { 4 };
    let mut budget = Budget::default();
    let mut spans = Vec::new();
    let mut start = 0;
    for (index, chunk) in data.chunks_exact(width).enumerate() {
        let end = index * width;
        if chunk[0] != 0 || (wide && chunk[1] != 0) {
            if spans.len() >= MAX_INPUT_PATHS {
                return Err(TooLarge);
            }
            if end - start >= max_len {
                return Err(Invalid);
            }
            continue;
        }
        if start == end {
            return (!spans.is_empty()).then_some((wide, spans)).ok_or(Invalid);
        }
        if wide {
            budget.add_bytes(end - start).ok_or(TooLarge)?;
        }
        spans.push(&data[start..end]);
        start = end + width;
    }
    Err(Invalid) // missing second NUL
}

pub fn parse_hdrop(
    buf: &[u8],
    decode_ansi: impl FnMut(&[u8]) -> Option<PathBuf>,
) -> Option<Vec<PathBuf>> {
    parse_hdrop_checked(buf, decode_ansi).ok()
}

pub fn parse_hdrop_checked(
    buf: &[u8],
    mut decode_ansi: impl FnMut(&[u8]) -> Option<PathBuf>,
) -> Result<Vec<PathBuf>, Rejection> {
    let (wide, spans) = hdrop_entries(buf)?;
    let mut paths = Vec::with_capacity(spans.len());
    let mut budget = Budget::default();
    let mut units = Vec::new();
    for span in spans {
        let path = if wide {
            units.clear();
            units.extend(
                span.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair)),
            );
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStringExt;
                PathBuf::from(std::ffi::OsString::from_wide(&units))
            }
            #[cfg(not(windows))]
            PathBuf::from(String::from_utf16_lossy(&units))
        } else {
            let decoded = decode_ansi(span).ok_or(Invalid)?;
            budget.add_path(&decoded).ok_or(TooLarge)?;
            decoded
        };
        paths.push(path);
    }
    Ok(paths)
}

// Bound the cumulative work of ILCombine as well as each raw ITEMIDLIST.
// A huge shared parent must not be copied N times without a separate budget.
const MAX_PIDL_BYTES: usize = 2 * (MAX_PATH_UNITS + 1);

fn pidl_len(buf: &[u8]) -> Option<usize> {
    let buf = &buf[..buf.len().min(MAX_PIDL_BYTES)];
    let mut tail = buf;
    while let Some(head) = tail.get(..2) {
        match u16::from_le_bytes([head[0], head[1]]) as usize {
            0 => return Some(buf.len() - tail.len() + 2),
            1 => return None,
            size => tail = tail.get(size..)?,
        }
    }
    None
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn pidl_within_buf(buf: &[u8], offset: usize) -> bool {
    buf.get(offset..).and_then(pidl_len).is_some()
}

pub fn cida_count(buf: &[u8]) -> Result<usize, Rejection> {
    let count = u32::from_le_bytes(
        buf.get(..4)
            .ok_or(Invalid)?
            .try_into()
            .map_err(|_| Invalid)?,
    ) as usize;
    if count > MAX_INPUT_PATHS || buf.len() > MAX_MEDIUM_BYTES {
        return Err(TooLarge);
    }
    (count != 0).then_some(count).ok_or(Invalid)
}

/// CIDA children are relative to a common parent. An empty *parent* is the
/// desktop, but an empty *child* could resolve to the parent itself. Reject it
/// and validate every child before calling the platform resolver even once.
pub fn resolve_cida<T>(
    buf: &[u8],
    mut resolve: impl FnMut(&[u8], &[u8]) -> Option<T>,
) -> Option<Vec<T>> {
    let count = cida_count(buf).ok()?;
    let table_end = (count + 2) * 4;
    let table = buf.get(4..table_end)?;
    let mut offsets = Vec::with_capacity(count + 1);
    for bytes in table.as_chunks::<4>().0 {
        let offset = u32::from_le_bytes(*bytes) as usize;
        if !(table_end..buf.len()).contains(&offset) {
            return None;
        }
        offsets.push(offset);
    }
    // Validate each range without reading past the next PIDL. Keep the original
    // order for dispatch: a CIDA offset table need not be sorted by address.
    let mut order: Vec<_> = (0..offsets.len()).collect();
    order.sort_unstable_by_key(|&i| offsets[i]);
    let mut lists = vec![&buf[..0]; offsets.len()];
    let mut end = buf.len();
    for &index in order.iter().rev() {
        let start = offsets[index];
        let data = buf.get(start..end)?;
        let len = pidl_len(data)?;
        if index != 0 && len == 2 {
            return None;
        }
        lists[index] = &data[..len];
        end = start;
    }
    let mut left = MAX_MEDIUM_BYTES;
    for child in &lists[1..] {
        let combined = lists[0].len() - 2 + child.len();
        if combined > MAX_PIDL_BYTES {
            return None;
        }
        left = left.checked_sub(combined)?;
    }
    lists[1..]
        .iter()
        .map(|child| resolve(lists[0], child))
        .collect()
}
