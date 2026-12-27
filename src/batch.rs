//! Shared batch-coordination infrastructure used by all three binaries
//! (zap, zapw, zapg). Collects paths from concurrently-launched Explorer
//! processes into a single deletion run.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const BATCH_POLL_INTERVAL: Duration = Duration::from_millis(100);
pub const BATCH_QUIET_POLLS: usize = 10;
pub const BATCH_MAX_POLLS: usize = 120;
/// Age threshold after which renamed `*.abandoned-<hex>` batch directories
/// are considered stale and removed best-effort during batch startup.
pub const STALE_ABANDONED_DIR_AGE: Duration = Duration::from_secs(60 * 60);
/// These are explicit input roots, NOT descendants walked inside a folder.
/// Count duplicates before deduplication. Windows measures UTF-16 bytes;
/// Unix keeps the original OS bytes and therefore preserves non-UTF-8 names.
pub const MAX_INPUT_PATHS: usize = 65_536;
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PATH_BYTES: usize = 2 * 32767;
const MAX_BATCH_FILES: usize = MAX_INPUT_PATHS;
const MAX_ENCODED_PATH_BYTES: usize = 2 * MAX_PATH_BYTES;
const MAX_BATCH_FILE_BYTES: u64 = (2 * MAX_INPUT_BYTES + 2 * MAX_INPUT_PATHS) as u64;

fn selection_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "selection exceeds 65536 paths, 32 MiB, or the single path limit; split it into smaller selections",
    )
}
fn malformed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "paths file contains no valid paths or an invalid entry; entire selection rejected",
    )
}
#[cfg(windows)]
pub(crate) fn native_bytes(s: &std::ffi::OsStr) -> usize {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().count().saturating_mul(2)
}
#[cfg(not(windows))]
pub(crate) fn native_bytes(s: &std::ffi::OsStr) -> usize {
    s.len()
}

#[derive(Default)]
pub struct InputBudget {
    bytes: usize,
    count: usize,
}
impl InputBudget {
    pub fn push(&mut self, path: &Path) -> io::Result<()> {
        if self.count >= MAX_INPUT_PATHS {
            return Err(selection_error());
        }
        let s = path.as_os_str();
        if s.is_empty() || s.as_encoded_bytes().contains(&0) {
            return Err(malformed());
        }
        let len = native_bytes(s);
        if len > MAX_PATH_BYTES || len > MAX_INPUT_BYTES - self.bytes {
            return Err(selection_error());
        }
        self.bytes += len;
        self.count += 1;
        Ok(())
    }
}
pub fn validate_combined_refs<'p>(
    existing: impl Iterator<Item = &'p Path>,
    added: &[PathBuf],
) -> io::Result<()> {
    let mut budget = InputBudget::default();
    for p in existing {
        budget.push(p)?;
    }
    for p in added {
        budget.push(p)?;
    }
    Ok(())
}
pub fn validate_combined(existing: &[PathBuf], added: &[PathBuf]) -> io::Result<()> {
    validate_combined_refs(existing.iter().map(PathBuf::as_path), added)
}
pub fn validate_input(paths: &[PathBuf]) -> io::Result<()> {
    validate_combined(&[], paths)
}

/// Limit tokens independently from the final operand budget. In particular a
/// virtual iterator of arguments must not turn into an unbounded Vec.
pub fn checked_arguments(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> io::Result<Vec<std::ffi::OsString>> {
    let mut bytes = 0usize;
    let mut out = Vec::new();
    for a in args {
        bytes = bytes.saturating_add(native_bytes(&a));
        if out.len() >= 2 * MAX_INPUT_PATHS + 128 || bytes > MAX_INPUT_BYTES + 256 * 1024 {
            return Err(selection_error());
        }
        out.push(a);
    }
    Ok(out)
}

/// Returns the batch coordination root. Respects `ZAP_BATCH_ROOT` for
/// test isolation; defaults to `%TEMP%` when the env var is unset.
pub fn batch_root() -> PathBuf {
    std::env::var("ZAP_BATCH_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
}

/// Stable identifier of one batch scope: the binary plus every option that
/// changes what happens to the collected paths.
///
/// Only launches with the same scope may merge. A shared scope let a path
/// sent to "Move to Recycle Bin" (or to the confirmation dialog) be picked
/// up by a running "Delete permanently" leader and erased silently.
pub fn batch_scope(binary: &str, config: &str) -> String {
    // FNV-1a: deterministic across processes and builds, unlike `Hash`.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in binary
        .as_bytes()
        .iter()
        .chain(b"\0")
        .chain(config.as_bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{binary}-{hash:016x}")
}

/// Returns the batch paths directory for `scope` within the batch root.
pub fn batch_paths_dir(scope: &str) -> PathBuf {
    batch_root().join(format!("zap-batch-v2-paths-{scope}.d"))
}

/// Returns the batch lock file for `scope` within the batch root.
pub fn batch_lock_file(scope: &str) -> PathBuf {
    batch_root().join(format!("zap-batch-v2-{scope}.lock"))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap());
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(s.len() / 2);
    for chunk in s.as_bytes().as_chunks::<2>().0 {
        let hi = hex_byte(chunk[0])?;
        let lo = hex_byte(chunk[1])?;
        bytes.push((hi << 4) | lo);
    }
    Some(bytes)
}

fn hex_byte(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// One batch line per path, in the platform's native, lossless unit:
/// UTF-16 code units on Windows (four hex digits each), raw bytes on Unix.
/// Decoding goes through safe constructors only — a corrupted or hostile
/// batch file can yield a wrong path, never undefined behavior.
#[cfg(windows)]
fn encode_path(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    let bytes: Vec<u8> = path
        .as_os_str()
        .encode_wide()
        .flat_map(u16::to_be_bytes)
        .collect();
    hex_encode(&bytes)
}

#[cfg(windows)]
fn decode_path(line: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let bytes = hex_decode(line)?;
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect();
    Some(PathBuf::from(std::ffi::OsString::from_wide(&units)))
}

#[cfg(unix)]
fn encode_path(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    hex_encode(path.as_os_str().as_bytes())
}

#[cfg(unix)]
fn decode_path(line: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(hex_decode(
        line,
    )?)))
}

#[cfg(not(any(windows, unix)))]
fn encode_path(path: &Path) -> String {
    hex_encode(path.to_string_lossy().as_bytes())
}

#[cfg(not(any(windows, unix)))]
fn decode_path(line: &str) -> Option<PathBuf> {
    String::from_utf8(hex_decode(line)?).ok().map(PathBuf::from)
}

#[inline]
fn is_committed_batch_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "txt")
}

/// Batch directories are coordination state. Refuse links/reparse points so a
/// stale cleanup or hostile replacement cannot redirect reads and writes.
fn ensure_plain_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch paths directory is not a plain directory",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "batch paths directory is a reparse point",
            ));
        }
    }
    Ok(())
}

fn set_no_follow(options: &mut OpenOptions) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x20_000;
        options.custom_flags(O_NOFOLLOW);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x100;
        options.custom_flags(O_NOFOLLOW);
    }
}

fn validate_batch_file_metadata(metadata: &fs::Metadata) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "paths file is not a regular file",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paths file is a reparse point",
            ));
        }
    }
    Ok(())
}

fn reject_existing_batch_link(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "paths file is a symbolic link",
                ));
            }
            validate_batch_file_metadata(&metadata)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn open_batch_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    set_no_follow(&mut options);
    options.open(path)
}

fn open_batch_truncate(path: &Path) -> io::Result<File> {
    reject_existing_batch_link(path)?;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    set_no_follow(&mut options);
    let file = options.open(path)?;
    validate_batch_file_metadata(&file.metadata()?)?;
    Ok(file)
}

fn open_batch_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    set_no_follow(&mut options);
    let file = options.open(path)?;
    validate_batch_file_metadata(&file.metadata()?)?;
    Ok(file)
}

pub fn batch_state(paths_dir: &Path) -> usize {
    if ensure_plain_directory(paths_dir).is_err() {
        return 0;
    }
    fs::read_dir(paths_dir)
        .into_iter()
        .flat_map(|entries| entries.flatten())
        .filter(|entry| {
            is_committed_batch_file(&entry.path())
                // Use the directory record and avoid following a hostile
                // symlink named `*.txt` during 100 ms quiet polls.
                && entry.file_type().is_ok_and(|file_type| file_type.is_file())
        })
        .take(MAX_BATCH_FILES)
        .count()
}

pub fn wait_for_batch_quiet(paths_dir: &Path, required_quiet_polls: usize, max_polls: usize) {
    let mut last_state = batch_state(paths_dir);
    let mut quiet_polls = 0;

    for _ in 0..max_polls {
        thread::sleep(BATCH_POLL_INTERVAL);
        let current_state = batch_state(paths_dir);
        if current_state == last_state {
            quiet_polls += 1;
            if quiet_polls >= required_quiet_polls {
                break;
            }
        } else {
            quiet_polls = 0;
            last_state = current_state;
        }
    }
}

// A stable, never-unlinked mutex serializes publication against sealing. The
// leader holds a separate kernel lock for the entire generation. A crash
// releases both automatically; neither PID reuse nor malformed heartbeat
// contents can make a successor inherit an abandoned selection.
fn coordination_file(path: &Path) -> io::Result<File> {
    reject_existing_batch_link(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    set_no_follow(&mut options);
    let file = options.open(path)?;
    validate_batch_file_metadata(&file.metadata()?)?;
    Ok(file)
}

fn publication_gate(lock_file: &Path) -> io::Result<File> {
    let gate = coordination_file(&lock_file.with_extension("publish-gate"))?;
    gate.lock()?;
    Ok(gate)
}

/// Publish and elect under one gate. None means an active leader accepted
/// the record. The returned handle must survive through final collection.
pub fn publish_group(dir: &Path, lock_file: &Path, paths: &[PathBuf]) -> io::Result<Option<File>> {
    validate_input(paths)?;
    let mut budget = InputBudget::default();
    let mut absolute = Vec::with_capacity(paths.len());
    for path in paths {
        let path = std::path::absolute(path)?;
        budget.push(&path)?;
        absolute.push(path);
    }
    if absolute.is_empty() {
        return Err(malformed());
    }
    if let Some(parent) = lock_file.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
        ensure_plain_directory(parent)?;
        cleanup_stale_abandoned_dirs(parent);
    }
    if let Some(dir_parent) = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && lock_file.parent() != Some(*p))
    {
        cleanup_stale_abandoned_dirs(dir_parent);
    }
    let _gate = publication_gate(lock_file)?;
    let lock = coordination_file(lock_file)?;
    let leader = match lock.try_lock() {
        Ok(()) => {
            // Never replay a previous generation, even after a partial seal.
            match ensure_plain_directory(dir) {
                Ok(()) => {
                    if fs::read_dir(dir)?.next().transpose()?.is_some() {
                        fs::rename(
                            dir,
                            dir.with_extension(format!(
                                "abandoned-{:032x}",
                                rand::random::<u128>()
                            )),
                        )?;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            // Never update heartbeat bytes through an existing name: even a
            // regular stale lock could be a hard link to an unrelated file.
            drop(lock);
            fs::remove_file(lock_file)?;
            let fresh = try_acquire_lock(lock_file)?;
            fresh.try_lock()?;
            Some(fresh)
        }
        Err(fs::TryLockError::WouldBlock) => None,
        Err(fs::TryLockError::Error(e)) => return Err(e),
    };
    write_batch_paths(dir, &absolute)?;
    Ok(leader)
}

pub fn write_batch_paths(paths_dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
    validate_input(paths)?;
    if paths.is_empty() {
        return Err(malformed());
    }
    fs::create_dir_all(paths_dir)?;
    ensure_plain_directory(paths_dir)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    let nonce = rand::random::<u64>();

    for attempt in 0..100_u32 {
        let path = paths_dir.join(format!("{timestamp}-{pid}-{nonce}-{attempt}.txt.tmp"));
        match open_batch_new(&path) {
            Ok(file) => {
                let mut writer = BufWriter::with_capacity(64 * 1024, file);
                for p in paths {
                    writeln!(writer, "{}", encode_path(p))?;
                }
                writer.flush()?;
                drop(writer);

                let final_path = path.with_extension("txt");
                if let Err(err) = fs::rename(&path, &final_path) {
                    let _ = fs::remove_file(&path);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique batch path file",
    ))
}

/// Claim each private committed batch record at most once. The *entire*
/// claimed selection is rejected on malformed data or overflow. Do not leave
/// a suffix for a future destructive operation to pick up by surprise.
pub fn try_read_batch_paths(paths_dir: &Path) -> io::Result<Vec<PathBuf>> {
    match ensure_plain_directory(paths_dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    }
    let entries = match fs::read_dir(paths_dir) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut problem = None;
    let mut files = Vec::new();
    let nonce = rand::random::<u64>();
    for entry in entries {
        let item = match entry {
            Ok(item) => item,
            Err(e) => {
                problem = Some(e);
                continue;
            }
        };
        let name = item.file_name();
        if !is_committed_batch_file(Path::new(&name)) {
            continue;
        }
        match item.file_type() {
            Ok(t) if t.is_dir() => continue,
            Ok(t) if !t.is_file() => {
                problem = Some(malformed());
                continue;
            }
            Err(e) => {
                problem = Some(e);
                continue;
            }
            _ => {}
        }
        let mut claimed = name.clone();
        claimed.push(format!(".{nonce:016x}.claim"));
        if let Err(e) = fs::rename(paths_dir.join(name), paths_dir.join(&claimed)) {
            if e.kind() != io::ErrorKind::NotFound {
                problem = Some(e);
            }
            continue;
        }
        if files.len() >= MAX_BATCH_FILES {
            problem = Some(selection_error());
            // This was our own claimed coordination record, never a target path.
            let _ = fs::remove_file(paths_dir.join(claimed));
        } else {
            files.push(claimed);
        }
    }
    files.sort_unstable();
    let mut paths = Vec::new();
    let mut budget = InputBudget::default();
    for file in files {
        let path = paths_dir.join(file);
        if problem.is_none() {
            if let Err(e) = append_file(&path, &mut paths, &mut budget) {
                problem = Some(e);
            }
        }
        let _ = fs::remove_file(&path);
    }
    if let Some(e) = problem {
        return Err(e);
    }
    Ok(paths)
}
/// Compatibility adapter; production consumers use the fallible form.
pub fn read_batch_paths(paths_dir: &Path) -> Vec<PathBuf> {
    try_read_batch_paths(paths_dir).unwrap_or_default()
}

/// One complete record per line. Never skip a malformed record or return a
/// truncated prefix. Bound reads even when a file grows after the size check.
fn append_file(path: &Path, paths: &mut Vec<PathBuf>, budget: &mut InputBudget) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "paths file is not a regular file",
        ));
    }
    if meta.len() > MAX_BATCH_FILE_BYTES {
        return Err(selection_error());
    }
    let file = open_batch_read(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || opened.len() != meta.len() {
        return Err(malformed());
    }
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut bytes = 0u64;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take((MAX_ENCODED_PATH_BYTES + 3) as u64)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > meta.len() || line.pop() != Some(b'\n') {
            return Err(malformed());
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.is_empty()
            || line.len() > MAX_ENCODED_PATH_BYTES
            || !line.iter().all(u8::is_ascii_hexdigit)
        {
            return Err(malformed());
        }
        if budget.count >= MAX_INPUT_PATHS || line.len() / 2 > MAX_INPUT_BYTES - budget.bytes {
            return Err(selection_error());
        }
        let decoded = decode_path(std::str::from_utf8(&line).map_err(|_| malformed())?)
            .ok_or_else(malformed)?;
        budget.push(&decoded)?;
        paths.push(decoded);
    }
    if bytes == 0 || bytes != meta.len() || reader.get_ref().metadata()?.len() != bytes {
        return Err(malformed());
    }
    Ok(())
}

/// Write encoded paths to a single one-shot handoff file.
pub fn write_paths_file(path: &Path, paths: &[PathBuf]) -> io::Result<()> {
    validate_input(paths)?;
    if paths.is_empty() {
        return Err(malformed());
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
        ensure_plain_directory(parent)?;
    }
    let file = open_batch_truncate(path)?;
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    for p in paths {
        writeln!(writer, "{}", encode_path(p))?;
    }
    writer.flush()
}

/// Read encoded paths from a one-shot handoff file (`--paths-file`).
pub fn read_paths_file(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    append_file(path, &mut paths, &mut InputBudget::default())?;
    Ok(paths)
}

/// Read encoded paths from a one-shot handoff file and remove the file (`--consume-paths-file`).
pub fn read_and_remove_paths_file(path: &Path) -> io::Result<Vec<PathBuf>> {
    let paths = read_paths_file(path)?;
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "paths file contains no valid paths",
        ));
    }
    consume_manifest(path, &paths)?;
    Ok(paths)
}

/// Only the winner of the rename may use this one-shot selection. Recheck
/// the exact native spelling after claiming, not normalized Path equality.
pub fn consume_manifest(path: &Path, expected: &[PathBuf]) -> io::Result<()> {
    reject_existing_batch_link(path)?;
    let claim = path.with_file_name(format!(".zap-{:032x}.claim", rand::random::<u128>()));
    fs::rename(path, &claim)?;
    let result = read_paths_file(&claim).and_then(|actual| {
        if expected.is_empty()
            || !actual
                .iter()
                .map(|p| p.as_os_str())
                .eq(expected.iter().map(|p| p.as_os_str()))
        {
            return Err(malformed());
        }
        fs::remove_file(&claim)
    });
    if result.is_err() && fs::hard_link(&claim, path).is_ok() {
        let _ = fs::remove_file(&claim);
    }
    result
}

/// Retire the lock even on invalid inputs. Production users must observe
/// the error before applying anything to earlier roots.
pub fn try_release_and_collect(
    paths_dir: &Path,
    lock_file: &Path,
    lock: Option<File>,
) -> io::Result<Vec<PathBuf>> {
    let _gate = publication_gate(lock_file)?;
    // Claim everything while we still own the lock. If the lock is released
    // first, a new leader can commit a file between unlock and read and the
    // old leader can steal it (or remove its directory).
    let rest = try_read_batch_paths(paths_dir);
    // Rename the lock before dropping it. This makes the handoff atomic from
    // the next leader's perspective: it can create the canonical lock without
    // a subsequent cleanup removing that new lock file.
    let retired = lock_file.with_extension(format!(
        "released-{}-{}.lock",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    if fs::rename(lock_file, &retired).is_ok() {
        drop(lock);
        let _ = fs::remove_file(retired);
    } else {
        drop(lock);
        let _ = fs::remove_file(lock_file);
    }
    // Do not recursively remove this directory: a new leader may already have
    // created files after the lock handoff. Empty-directory cleanup is safe.
    let _ = fs::remove_dir(paths_dir);
    rest
}

/// Seal one group before starting any destructive operation. Both the initial
/// and final claim must succeed, even if the first already supplied 4096 paths.
pub fn finish_group(dir: &Path, lock_file: &Path, lock: Option<File>) -> io::Result<Vec<PathBuf>> {
    let initial = try_read_batch_paths(dir);
    // Always retire the lock, including when the initial claim is corrupt.
    let rest = try_release_and_collect(dir, lock_file, lock);
    let mut queue = initial?;
    let rest = rest?;
    validate_combined(&queue, &rest)?;
    queue.extend(rest);
    crate::path_utils::dedup_paths(&mut queue);
    Ok(queue)
}

/// Compatibility adapter; production consumers use the fallible form.
pub fn release_and_collect(paths_dir: &Path, lock_file: &Path, lock: Option<File>) -> Vec<PathBuf> {
    try_release_and_collect(paths_dir, lock_file, lock).unwrap_or_default()
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct LockSnapshot {
    content: String,
    modified: SystemTime,
}

/// Read the bounded lock payload and its mtime as one stale-cleanup snapshot.
/// A second read immediately before retirement narrows the rename race: an
/// active owner that refreshes its heartbeat is no longer eligible for cleanup.
fn lock_snapshot(path: &Path) -> io::Result<LockSnapshot> {
    // Lock contents participate in stale-owner decisions. Never follow a
    // replacement symlink/reparse point while reading that decision input.
    let file = open_batch_read(path)?;
    let modified = file.metadata()?.modified()?;
    let mut content = String::new();
    file.take(257).read_to_string(&mut content)?;
    if content.len() > 256 {
        return Err(malformed());
    }
    Ok(LockSnapshot { content, modified })
}

fn lock_snapshot_unchanged(path: &Path, expected: &LockSnapshot) -> bool {
    lock_snapshot(path).is_ok_and(|current| current == *expected)
}

fn remove_stale_batch_records(paths_dir: &Path, before_nanos: u128) {
    if ensure_plain_directory(paths_dir).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(paths_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_committed_batch_file(&path) {
            continue;
        }
        // Writers include their creation timestamp in the committed filename.
        // Keep records published after the stale lock was written, even when
        // they race this cleanup and belong to the next coordinator.
        let Some(timestamp) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.split('-').next())
            .and_then(|prefix| prefix.parse::<u128>().ok())
        else {
            continue;
        };
        if timestamp < before_nanos {
            let _ = fs::remove_file(path);
        }
    }
    // Only remove an empty directory. A concurrent writer may have recreated
    // it after the stale lock was claimed; never recursively delete that work.
    let _ = fs::remove_dir(paths_dir);
}

fn is_abandoned_dir_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    let Some(hex) = ext.strip_prefix("abandoned-") else {
        return false;
    };
    hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Remove a plain abandoned batch directory without ever following symlinks or
/// Windows reparse points. Bounded recursion prevents pathological nesting.
fn remove_abandoned_dir_safely(path: &Path, depth: usize) {
    if depth > 4 || ensure_plain_directory(path).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        let Ok(meta) = fs::symlink_metadata(&child) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) {
            if meta.is_dir() {
                let _ = fs::remove_dir(&child);
            } else {
                let _ = fs::remove_file(&child);
            }
        } else if meta.is_dir() {
            remove_abandoned_dir_safely(&child, depth + 1);
        } else {
            let _ = fs::remove_file(&child);
        }
    }
    let _ = fs::remove_dir(path);
}

fn cleanup_stale_abandoned_dirs_older_than(parent: &Path, max_age: Duration) {
    if ensure_plain_directory(parent).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        if !is_abandoned_dir_name(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || is_symlink_or_reparse(&meta) {
            continue;
        }
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= max_age);
        if is_stale {
            remove_abandoned_dir_safely(&path, 0);
        }
    }
}

/// Best-effort cleanup of stale `*.abandoned-<hex>` batch directories older
/// than [`STALE_ABANDONED_DIR_AGE`] (1 hour) in `parent`. Never follows
/// symlinks/reparse points and never fails the current batch.
pub fn cleanup_stale_abandoned_dirs(parent: &Path) {
    cleanup_stale_abandoned_dirs_older_than(parent, STALE_ABANDONED_DIR_AGE);
}

pub fn cleanup_stale_batch(paths_dir: &Path, lock_file: &Path) {
    if let Some(parent) = paths_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        cleanup_stale_abandoned_dirs(parent);
    }
    let snapshot = match lock_snapshot(lock_file) {
        Ok(snapshot) => snapshot,
        Err(_) => return,
    };
    let stale_tick = {
        // First line is PID, second line is the lock's heartbeat tick.
        let is_alive = snapshot
            .content
            .lines()
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(is_pid_alive);
        let tick = snapshot
            .content
            .lines()
            .nth(1)
            .and_then(|s| s.parse::<u128>().ok());
        let is_stale_mtime = snapshot
            .modified
            .elapsed()
            .ok()
            .is_some_and(|elapsed| elapsed > Duration::from_secs(30));
        (!is_alive && is_stale_mtime).then_some(tick).flatten()
    };

    let Some(before_nanos) = stale_tick else {
        return;
    };

    // Do not retire a lock whose owner refreshed it while we were reading.
    // This is a best-effort compare-and-swap for platforms without a shared
    // advisory lock; the post-rename check below handles writes during rename.
    if !lock_snapshot_unchanged(lock_file, &snapshot) {
        return;
    }

    // Claim the stale lock atomically before touching its records. Writers
    // publish path files before trying to acquire this lock, so recursive
    // deletion of `paths_dir` races with a new invocation and can lose a
    // selection. Retire only records older than this lock; files published
    // after the claim remain for the next coordinator.
    let retired = lock_file.with_extension(format!(
        "stale-{}-{}.lock",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    if fs::rename(lock_file, &retired).is_ok() {
        // An owner can still write through an already-open handle after the
        // rename. Never delete records unless the retired payload is exactly
        // the stale snapshot we inspected. If it changed, restore the lock
        // when possible and leave its records untouched for the owner.
        if !lock_snapshot_unchanged(&retired, &snapshot) {
            if !lock_file.exists() {
                let _ = fs::rename(&retired, lock_file);
            }
            return;
        }
        let _ = fs::remove_file(retired);
        remove_stale_batch_records(paths_dir, before_nanos);
    }
}

pub fn try_acquire_lock(lock_file: &Path) -> io::Result<File> {
    let mut lock = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(lock_file)?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    writeln!(lock, "{pid}")?;
    writeln!(lock, "{nanos}")?;
    lock.flush()?;
    Ok(lock)
}

/// Refresh the timestamp without growing the heartbeat file indefinitely.
/// The process still owns the open handle, so rewriting PID + timestamp is
/// sufficient and keeps stale-lock inspection bounded.
pub fn touch_lock(lock: &mut File) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    if lock.set_len(0).is_err() || lock.seek(SeekFrom::Start(0)).is_err() {
        return;
    }
    let _ = writeln!(lock, "{}", std::process::id());
    let _ = writeln!(lock, "{nanos}");
    let _ = lock.flush();
}

/// Reopen `lock_file`, truncate, and write the current PID + timestamp.
/// This allows a background worker to adopt ownership of a lock that was
/// created by a short-lived launcher process, keeping mtime fresh so that
/// `cleanup_stale_batch` does not treat an active batch as abandoned.
pub fn refresh_lock_owner(lock_file: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x20_000;
        options.custom_flags(O_NOFOLLOW);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x100;
        options.custom_flags(O_NOFOLLOW);
    }
    let mut lock = options.open(lock_file)?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch lock is not a regular file",
        ));
    }
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    writeln!(lock, "{pid}")?;
    writeln!(lock, "{nanos}")?;
    lock.flush()?;
    Ok(lock)
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    extern "system" {
        fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut c_void;
        fn CloseHandle(hObject: *mut c_void) -> i32;
        fn GetExitCodeProcess(hProcess: *mut c_void, lpExitCode: *mut u32) -> i32;
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn is_pid_alive(_pid: u32) -> bool {
    // Non-Windows: we don't have batch-mode Explorer integration, so
    // this code path is unreachable. Default to false (stale).
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("zap-batch-test-{id}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn publish_recovers_abandoned_generation_and_seals_followers() {
        let root = temp_dir();
        let dir = root.join("records");
        let lock = root.join("leader.lock");
        let publish = |name: &str| publish_group(&dir, &lock, &[PathBuf::from(name)]).unwrap();
        drop(publish("abandoned").unwrap());
        fs::write(&lock, [0xff; 300]).unwrap();
        let mut leader = publish("first").unwrap();
        touch_lock(&mut leader);
        assert!(publish("second").is_none());
        let mut paths = finish_group(&dir, &lock, Some(leader)).unwrap();
        paths.sort();
        assert_eq!(
            paths,
            [
                std::path::absolute("first").unwrap(),
                std::path::absolute("second").unwrap()
            ]
        );
        let late = publish("late").unwrap();
        assert_eq!(
            finish_group(&dir, &lock, Some(late)).unwrap(),
            [std::path::absolute("late").unwrap()]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn consume_has_one_winner() {
        let root = temp_dir();
        let manifest = root.join("input.paths");
        let expected = [root.join("selected")];
        write_paths_file(&manifest, &expected).unwrap();
        std::thread::scope(|scope| {
            let other = scope.spawn(|| consume_manifest(&manifest, &expected));
            let ours = consume_manifest(&manifest, &expected);
            assert_ne!(ours.is_ok(), other.join().unwrap().is_ok());
        });
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_read_batch_paths_ignores_non_txt_entries_without_metadata_dependency() {
        let dir = temp_dir();
        let wanted = PathBuf::from(r"C:\Users\example\wanted.txt");
        write_batch_paths(&dir, std::slice::from_ref(&wanted)).unwrap();
        fs::write(dir.join("partial.txt.tmp"), "43415c746d70\n").unwrap();
        fs::write(dir.join("notes.log"), "43415c6c6f67\n").unwrap();
        fs::create_dir(dir.join("nested.txt")).unwrap();

        let paths = read_batch_paths(&dir);
        assert_eq!(paths, vec![wanted]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn test_batch_paths_roundtrip_unpaired_surrogates_and_reject_garbage() {
        use std::os::windows::ffi::OsStringExt;
        let dir = temp_dir();
        // Valid on NTFS but not valid UTF-16: must survive unchanged.
        let odd = PathBuf::from(std::ffi::OsString::from_wide(&[
            b'C' as u16,
            b':' as u16,
            b'\\' as u16,
            0xD800,
            b'x' as u16,
        ]));
        write_batch_paths(&dir, std::slice::from_ref(&odd)).unwrap();
        assert_eq!(try_read_batch_paths(&dir).unwrap(), vec![odd.clone()]);
        write_batch_paths(&dir, std::slice::from_ref(&odd)).unwrap();
        // Hand-written garbage: odd digit counts, non-hex, half a unit.
        fs::write(dir.join("zz-garbage.txt"), "abc\nzzzz\n00410\nf0\n").unwrap();
        assert!(try_read_batch_paths(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn write_paths_file_rejects_symlink_without_touching_target() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir();
        let victim = dir.join("victim.txt");
        let handoff = dir.join("handoff.txt");
        fs::write(&victim, b"keep me").unwrap();
        symlink(&victim, &handoff).unwrap();

        let error = write_paths_file(&handoff, &[PathBuf::from("/selected")])
            .expect_err("handoff writes must not follow symlinks");
        assert!(matches!(
            error.kind(),
            io::ErrorKind::InvalidInput | io::ErrorKind::Other
        ));
        assert_eq!(fs::read(&victim).unwrap(), b"keep me");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_read_batch_paths_claims_each_file_once() {
        let dir = temp_dir();
        let first = PathBuf::from(r"C:\first");
        write_batch_paths(&dir, std::slice::from_ref(&first)).unwrap();
        assert_eq!(read_batch_paths(&dir), vec![first]);
        // A second reader (or a later poll) must not get the same path.
        assert!(read_batch_paths(&dir).is_empty());

        let late = PathBuf::from(r"C:\late");
        write_batch_paths(&dir, std::slice::from_ref(&late)).unwrap();
        assert_eq!(read_batch_paths(&dir), vec![late]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_release_and_collect_returns_late_paths_and_frees_scope() {
        // Regression: a launch that lost the lock race just before the
        // leader wiped the directory was silently dropped.
        let dir = temp_dir();
        let paths_dir = dir.join("paths");
        let lock_file = dir.join("lock");
        let lock = try_acquire_lock(&lock_file).unwrap();
        let late = PathBuf::from(r"C:\late-arrival");
        write_batch_paths(&paths_dir, std::slice::from_ref(&late)).unwrap();
        assert!(
            try_acquire_lock(&lock_file).is_err(),
            "follower loses the race"
        );

        assert_eq!(
            release_and_collect(&paths_dir, &lock_file, Some(lock)),
            vec![late]
        );
        assert!(!paths_dir.exists());
        // The next launch becomes a leader instead of exiting.
        assert!(try_acquire_lock(&lock_file).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_batch_state_counts_committed_txt_without_metadata() {
        let dir = temp_dir();
        fs::write(dir.join("first.txt"), "00\n").unwrap();
        fs::write(dir.join("second.txt"), "00\n").unwrap();
        fs::write(dir.join("partial.txt.tmp"), "00\n").unwrap();
        fs::write(dir.join("notes.log"), "00\n").unwrap();
        fs::create_dir(dir.join("nested.txt")).unwrap();

        assert_eq!(batch_state(&dir), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_read_batch_paths_rejects_oversized_files() {
        let dir = temp_dir();
        let oversized = File::create(dir.join("oversized.txt")).unwrap();
        oversized.set_len(MAX_BATCH_FILE_BYTES + 1).unwrap();
        drop(oversized);

        assert!(read_batch_paths(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_touch_lock_keeps_heartbeat_compact() {
        let dir = temp_dir();
        let lock_path = dir.join("lock");
        let mut lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        for _ in 0..1_000 {
            touch_lock(&mut lock);
        }
        drop(lock);

        let content = fs::read_to_string(&lock_path).unwrap();
        assert_eq!(content.lines().count(), 2);
        assert!(fs::metadata(&lock_path).unwrap().len() < 128);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_batch_paths_dir_respects_env_override() {
        let custom = std::env::temp_dir().join(format!("zap-batch-custom-{}", std::process::id()));
        std::env::set_var("ZAP_BATCH_ROOT", &custom);
        // batch_root and derived functions must pick up env at call time
        assert!(batch_paths_dir("s").starts_with(&custom));
        assert!(batch_lock_file("s").starts_with(&custom));
        std::env::remove_var("ZAP_BATCH_ROOT");
    }

    #[test]
    fn test_batch_scope_separates_configurations() {
        let recycle = batch_scope("zapw", "recycle");
        assert_eq!(recycle, batch_scope("zapw", "recycle"));
        assert_ne!(recycle, batch_scope("zapw", "delete"));
        assert_ne!(recycle, batch_scope("zapg", "recycle"));
        assert_ne!(batch_lock_file(&recycle), batch_lock_file("zapw-other"));
        assert_ne!(batch_paths_dir(&recycle), batch_paths_dir("zapw-other"));
    }

    #[test]
    fn test_refresh_lock_owner_rewrites_lock_with_current_pid() {
        let dir = temp_dir();
        let lock_file = dir.join("lock");
        // Simulate an old lock from another PID
        fs::write(&lock_file, "99999\n1000\n").unwrap();
        let lock = refresh_lock_owner(&lock_file).unwrap();
        drop(lock);

        let content = fs::read_to_string(&lock_file).unwrap();
        let first_line = content.lines().next().unwrap();
        let pid: u32 = first_line.parse().unwrap();
        // The refresh must have written our PID, not the old one
        assert_eq!(pid, std::process::id());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_read_batch_paths_handles_partial_write_rename() {
        let dir = temp_dir();
        let path1 = PathBuf::from(r"C:\Users\example\file1.txt");
        let path2 = PathBuf::from(r"C:\Users\example\file2.txt");

        write_batch_paths(&dir, &[path1.clone(), path2.clone()]).unwrap();
        let paths = read_batch_paths(&dir);
        assert_eq!(paths, vec![path1, path2]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_refresh_lock_owner_truncates_old_tick_lines() {
        let dir = temp_dir();
        let lock_file = dir.join("lock");
        fs::write(&lock_file, "11111\n100\n").unwrap();

        // Open and add tick lines
        let mut lock = OpenOptions::new().append(true).open(&lock_file).unwrap();
        writeln!(lock, "tick:200").unwrap();
        writeln!(lock, "tick:300").unwrap();
        lock.flush().unwrap();
        drop(lock);

        // Now refresh -- should truncate to just PID + nanos
        let lock = refresh_lock_owner(&lock_file).unwrap();
        drop(lock);

        let content = fs::read_to_string(&lock_file).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "should have exactly PID + nanos lines");
        assert!(
            !lines[0].starts_with("tick:"),
            "no tick lines after refresh"
        );
        let pid: u32 = lines[0].parse().unwrap();
        assert_eq!(pid, std::process::id());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_writers_lose_nothing() {
        use std::collections::HashSet;
        use std::sync::{
            atomic::{AtomicBool, Ordering as AtomicOrdering},
            Arc,
        };

        let root = temp_dir();
        let paths_dir = root.join("paths");
        let lock_file = root.join("lock");
        let lock = try_acquire_lock(&lock_file).unwrap();

        let done = Arc::new(AtomicBool::new(false));
        let collected = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));

        let reader_dir = paths_dir.clone();
        let reader_done = Arc::clone(&done);
        let reader_collected = Arc::clone(&collected);
        let reader = std::thread::spawn(move || {
            while !reader_done.load(AtomicOrdering::Acquire) {
                let batch = read_batch_paths(&reader_dir);
                if !batch.is_empty() {
                    reader_collected.lock().unwrap().extend(batch);
                } else {
                    std::thread::yield_now();
                }
            }
        });

        let mut writers = Vec::with_capacity(32);
        for tid in 0..32usize {
            let dir = paths_dir.clone();
            writers.push(std::thread::spawn(move || {
                for idx in 0..125usize {
                    let p = PathBuf::from(format!(r"C:\batch\t{tid}\item_{idx}.bin"));
                    write_batch_paths(&dir, std::slice::from_ref(&p)).unwrap();
                }
            }));
        }
        for w in writers {
            w.join().unwrap();
        }
        done.store(true, AtomicOrdering::Release);
        reader.join().unwrap();

        let tail = release_and_collect(&paths_dir, &lock_file, Some(lock));
        let mut all = collected.lock().unwrap().clone();
        all.extend(tail);

        let expected: HashSet<PathBuf> = (0..32usize)
            .flat_map(|tid| {
                (0..125usize)
                    .map(move |idx| PathBuf::from(format!(r"C:\batch\t{tid}\item_{idx}.bin")))
            })
            .collect();
        let actual: HashSet<PathBuf> = all.iter().cloned().collect();
        assert_eq!(all.len(), 4000, "each path must be read exactly once");
        assert_eq!(actual, expected);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_write_read_and_consume_paths_file_roundtrip() {
        let dir = temp_dir();
        let file_path = dir.join("nested").join("handoff.paths");
        let long_name = "a".repeat(280);
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut expected = vec![
            PathBuf::from(r"C:\Users\Тест\файлы\пример.txt"),
            PathBuf::from(format!(r"C:\long\{long_name}.bin")),
        ];
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            expected.push(PathBuf::from(std::ffi::OsString::from_wide(&[
                b'C' as u16,
                b':' as u16,
                b'\\' as u16,
                0xD800,
                b'z' as u16,
            ])));
        }

        write_paths_file(&file_path, &expected).unwrap();
        assert_eq!(read_paths_file(&file_path).unwrap(), expected);
        assert!(file_path.exists());

        assert_eq!(read_and_remove_paths_file(&file_path).unwrap(), expected);
        assert!(!file_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_snapshot_detects_heartbeat_changes() {
        let dir = temp_dir();
        let lock_file = dir.join("lock");
        fs::write(&lock_file, "99999\n100\n").unwrap();
        let snapshot = lock_snapshot(&lock_file).unwrap();
        assert!(lock_snapshot_unchanged(&lock_file, &snapshot));
        fs::write(&lock_file, "99999\n200\n").unwrap();
        assert!(!lock_snapshot_unchanged(&lock_file, &snapshot));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_cleanup_keeps_records_published_after_lock_tick() {
        let dir = temp_dir();
        fs::write(dir.join("100-1-0.txt"), b"old\n").unwrap();
        fs::write(dir.join("200-1-0.txt"), b"new\n").unwrap();
        fs::write(dir.join("notes.log"), b"keep\n").unwrap();

        remove_stale_batch_records(&dir, 150);

        assert!(!dir.join("100-1-0.txt").exists());
        assert!(dir.join("200-1-0.txt").exists());
        assert!(dir.join("notes.log").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn refresh_lock_owner_rejects_symlink() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir();
        let victim = dir.join("victim");
        let lock_file = dir.join("lock");
        fs::write(&victim, b"keep me").unwrap();
        symlink(&victim, &lock_file).unwrap();

        assert!(refresh_lock_owner(&lock_file).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"keep me");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn lock_snapshot_rejects_symlink_without_reading_target() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir();
        let victim = dir.join("victim");
        let lock_file = dir.join("lock");
        fs::write(&victim, b"99999\n100\n").unwrap();
        symlink(&victim, &lock_file).unwrap();

        assert!(lock_snapshot(&lock_file).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"99999\n100\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_stale_abandoned_dirs_removes_only_stale_matching_plain_dirs() {
        let parent = temp_dir();
        let stale =
            parent.join("zap-batch-v2-paths-old.abandoned-0123456789abcdef0123456789abcdef");
        let non_matching = parent.join("keep-other-dir");
        let bad_hex = parent.join("zap-batch-v2-paths-bad.abandoned-not-hex");
        let regular_file =
            parent.join("zap-batch-v2-paths-file.abandoned-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");

        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("record.txt"), b"00\n").unwrap();
        fs::create_dir(&non_matching).unwrap();
        fs::create_dir(&bad_hex).unwrap();
        fs::write(&regular_file, b"keep").unwrap();

        #[cfg(windows)]
        let (junction_target, junction_link) = {
            let target = parent.join("junction-target");
            let link =
                parent.join("zap-batch-v2-paths-link.abandoned-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
            fs::create_dir(&target).unwrap();
            fs::write(target.join("precious.txt"), b"do not delete").unwrap();
            let status = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&link)
                .arg(&target)
                .output()
                .unwrap();
            assert!(status.status.success());
            (target, link)
        };

        thread::sleep(Duration::from_millis(120));

        let recent =
            parent.join("zap-batch-v2-paths-new.abandoned-fedcba9876543210fedcba9876543210");
        fs::create_dir(&recent).unwrap();
        fs::write(recent.join("fresh.txt"), b"00\n").unwrap();

        cleanup_stale_abandoned_dirs_older_than(&parent, Duration::from_millis(60));

        assert!(!stale.exists(), "stale abandoned directory must be removed");
        assert!(recent.exists(), "recent abandoned directory must be kept");
        assert!(non_matching.exists(), "unrelated directory must be kept");
        assert!(bad_hex.exists(), "non-hex abandoned name must be kept");
        assert!(
            regular_file.exists(),
            "regular file with matching name must be kept"
        );

        #[cfg(windows)]
        {
            assert!(
                junction_link.exists(),
                "reparse point / junction must not be removed"
            );
            assert!(
                junction_target.join("precious.txt").exists(),
                "target behind junction must never be touched"
            );
            let _ = fs::remove_dir(&junction_link);
        }

        let _ = fs::remove_dir_all(&parent);
    }
}
