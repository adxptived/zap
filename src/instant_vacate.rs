//! Instant Vacate (rename-then-delete) staging for directories.
//!
//! Moves a target directory to a hidden sibling `.zap-purging-<16-hex>` on the
//! exact same volume so the original path disappears immediately, then records
//! the staged path in `%LOCALAPPDATA%\zap\purging.json` so crashes leave a
//! discoverable orphan that can be cleaned up on the next run.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

static REGISTRY_MUTEX: Mutex<()> = Mutex::new(());

/// A directory that has been atomically renamed aside for background deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VacatedDir {
    pub original_path: PathBuf,
    pub staged_path: PathBuf,
    pub created_at_unix: u64,
}

/// Result of attempting to atomically vacate a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VacateOutcome {
    Vacated(VacatedDir),
    FallbackRequired(String),
}

/// Returns `true` if `meta` describes a symlink or Windows reparse point.
pub(crate) fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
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

/// Returns `true` when `path` exists as a plain directory (not a symlink or reparse point).
pub(crate) fn is_plain_directory(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    meta.is_dir() && !is_reparse_or_symlink(&meta)
}

/// Current UNIX timestamp in seconds.
pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Generate a random 16-character lowercase hexadecimal string.
pub(crate) fn random_hex_16() -> String {
    format!("{:016x}", rand::random::<u64>())
}

/// Atomically rename `src` to `dst` on the same volume only.
///
/// On Windows this calls `MoveFileExW` with `dwFlags = 0` (explicitly without
/// `MOVEFILE_COPY_ALLOWED` and without `MOVEFILE_REPLACE_EXISTING`) so it can
/// never silently copy across volumes or clobber an existing target.
#[cfg(windows)]
pub(crate) fn rename_same_volume(src: &Path, dst: &Path) -> io::Result<()> {
    extern "system" {
        fn MoveFileExW(
            existing_file_name: *const u16,
            new_file_name: *const u16,
            flags: u32,
        ) -> i32;
    }

    let src_wide = to_wide_nul(src);
    let dst_wide = to_wide_nul(dst);
    // SAFETY: Both buffers are live NUL-terminated UTF-16 strings for the duration of the call.
    let ok = unsafe { MoveFileExW(src_wide.as_ptr(), dst_wide.as_ptr(), 0) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Atomically rename `src` to `dst` on Unix.
#[cfg(not(windows))]
pub(crate) fn rename_same_volume(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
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

/// Best-effort atomic JSON write using a sibling temporary file and rename.
pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data.json".to_string());
    let tmp_name = format!(".{file_name}.{}.tmp", random_hex_16());
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    if let Err(err) = fs::write(&tmp_path, &json) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Default location of the purging registry (`%LOCALAPPDATA%\zap\purging.json` on Windows).
fn default_registry_path() -> PathBuf {
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("zap").join("purging.json");
    }
    if let Some(base) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(base).join("zap").join("purging.json");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("zap")
            .join("purging.json");
    }
    std::env::temp_dir().join("zap").join("purging.json")
}

fn load_registry_unlocked(registry_path: &Path) -> Vec<VacatedDir> {
    let Ok(bytes) = fs::read(registry_path) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn record_vacated_in(entry: &VacatedDir, registry_path: &Path) -> io::Result<()> {
    let _guard = REGISTRY_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
    let mut entries = load_registry_unlocked(registry_path);
    entries.retain(|existing| existing.staged_path != entry.staged_path);
    entries.push(entry.clone());
    write_json_atomic(registry_path, &entries)
}

/// Attempt to atomically move `path` to a hidden sibling directory on the same
/// volume, recording the staged path in `%LOCALAPPDATA%\zap\purging.json`.
pub fn try_vacate_directory(path: &Path) -> VacateOutcome {
    let registry_path = default_registry_path();
    try_vacate_directory_with_registry(path, &registry_path)
}

/// Deterministic variant of [`try_vacate_directory`] that uses `registry_path`
/// instead of the default `%LOCALAPPDATA%\zap\purging.json`.
pub fn try_vacate_directory_with_registry(path: &Path, registry_path: &Path) -> VacateOutcome {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) => {
            return VacateOutcome::FallbackRequired(format!("cannot inspect target: {err}"));
        }
    };

    if is_reparse_or_symlink(&meta) {
        return VacateOutcome::FallbackRequired(
            "refusing to vacate symlink or reparse point".to_string(),
        );
    }

    if !meta.is_dir() {
        return VacateOutcome::FallbackRequired("target is not a directory".to_string());
    }

    let validated = match crate::protect::validate_delete_target(path, false) {
        Ok(v) => v,
        Err(err) => return VacateOutcome::FallbackRequired(err.to_string()),
    };

    let Some(canonical) = validated.canonical else {
        return VacateOutcome::FallbackRequired(
            "refusing to vacate symlink or reparse point".to_string(),
        );
    };

    let Some(canonical_parent) = canonical.parent() else {
        return VacateOutcome::FallbackRequired("refusing to vacate filesystem root".to_string());
    };

    let stage_parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => canonical_parent,
    };

    let mut staged_path = None;
    for _ in 0..8 {
        let candidate = stage_parent.join(format!(".zap-purging-{}", random_hex_16()));
        if fs::symlink_metadata(&candidate).is_err() {
            staged_path = Some(candidate);
            break;
        }
    }
    let Some(staged_path) = staged_path else {
        return VacateOutcome::FallbackRequired(
            "could not allocate unique staging directory name".to_string(),
        );
    };

    if let Err(err) = rename_same_volume(path, &staged_path) {
        return VacateOutcome::FallbackRequired(format!("same-volume rename failed: {err}"));
    }

    let vacated = VacatedDir {
        original_path: path.to_path_buf(),
        staged_path,
        created_at_unix: now_unix_secs(),
    };

    // Best-effort persistence: the rename already succeeded.
    let _ = record_vacated_in(&vacated, registry_path);

    VacateOutcome::Vacated(vacated)
}

/// Remove `staged_path` from the default purging registry once background deletion finishes.
pub fn mark_vacated_cleaned(staged_path: &Path) {
    let registry_path = default_registry_path();
    mark_vacated_cleaned_in(staged_path, &registry_path);
}

/// Remove `staged_path` from `registry_path` once background deletion finishes.
pub fn mark_vacated_cleaned_in(staged_path: &Path, registry_path: &Path) {
    let _guard = REGISTRY_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
    let mut entries = load_registry_unlocked(registry_path);
    let before = entries.len();
    entries.retain(|entry| entry.staged_path != staged_path);
    if entries.len() != before {
        let _ = write_json_atomic(registry_path, &entries);
    }
}

/// List recorded vacated directories from the default registry that still exist
/// on disk as plain directories (never symlinks or reparse points).
pub fn list_orphaned_vacated() -> Vec<VacatedDir> {
    let registry_path = default_registry_path();
    list_orphaned_vacated_in(&registry_path)
}

/// List recorded vacated directories from `registry_path` that still exist on
/// disk as plain directories (never symlinks or reparse points).
pub fn list_orphaned_vacated_in(registry_path: &Path) -> Vec<VacatedDir> {
    let _guard = REGISTRY_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
    load_registry_unlocked(registry_path)
        .into_iter()
        .filter(|entry| is_plain_directory(&entry.staged_path))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn create_test_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!(
            "zap-vacate-test-{pid}-{id}-{:016x}",
            rand::random::<u64>()
        ));
        fs::create_dir(&dir).expect("create test dir");
        dir
    }

    fn create_dir_link(link: &Path, target: &Path) -> io::Result<()> {
        #[cfg(windows)]
        {
            // Junctions work without Administrator privileges on Windows and carry
            // FILE_ATTRIBUTE_REPARSE_POINT.
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status()?;
            if status.success() {
                Ok(())
            } else {
                Err(io::Error::other("mklink /J failed"))
            }
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link)
        }
    }

    #[test]
    fn vacate_records_orphan_and_cleans_up_registry() {
        let root = create_test_dir();
        let target = root.join("project");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("hello.txt"), b"payload").unwrap();
        let registry = root.join("purging.json");

        let outcome = try_vacate_directory_with_registry(&target, &registry);
        let vacated = match outcome {
            VacateOutcome::Vacated(v) => v,
            VacateOutcome::FallbackRequired(reason) => panic!("expected Vacated, got: {reason}"),
        };

        assert_eq!(vacated.original_path, target);
        assert!(!target.exists());
        assert!(vacated.staged_path.is_dir());
        assert_eq!(vacated.staged_path.parent(), Some(root.as_path()));
        let staged_name = vacated
            .staged_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(staged_name.starts_with(".zap-purging-"));
        assert_eq!(staged_name.len(), ".zap-purging-".len() + 16);
        assert!(vacated.staged_path.join("hello.txt").is_file());

        // Registry reports the staged directory as an orphan while it still exists.
        let orphans = list_orphaned_vacated_in(&registry);
        assert_eq!(orphans, vec![vacated.clone()]);

        // Deleting the staged directory and marking it cleaned removes it from orphans.
        fs::remove_dir_all(&vacated.staged_path).unwrap();
        mark_vacated_cleaned_in(&vacated.staged_path, &registry);
        assert!(list_orphaned_vacated_in(&registry).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_listing_skips_missing_and_symlink_entries() {
        let root = create_test_dir();
        let registry = root.join("purging.json");

        let real_target = root.join("real_target");
        fs::create_dir(&real_target).unwrap();
        let link_staged = root.join(".zap-purging-0000000000000001");
        create_dir_link(&link_staged, &real_target).unwrap();

        let missing_staged = root.join(".zap-purging-0000000000000002");

        let plain_staged = root.join(".zap-purging-0000000000000003");
        fs::create_dir(&plain_staged).unwrap();

        let entries = vec![
            VacatedDir {
                original_path: root.join("orig1"),
                staged_path: link_staged.clone(),
                created_at_unix: 100,
            },
            VacatedDir {
                original_path: root.join("orig2"),
                staged_path: missing_staged,
                created_at_unix: 101,
            },
            VacatedDir {
                original_path: root.join("orig3"),
                staged_path: plain_staged.clone(),
                created_at_unix: 102,
            },
        ];
        write_json_atomic(&registry, &entries).unwrap();

        let orphans = list_orphaned_vacated_in(&registry);
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].staged_path, plain_staged);

        #[cfg(windows)]
        let _ = fs::remove_dir(&link_staged);
        #[cfg(not(windows))]
        let _ = fs::remove_file(&link_staged);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn vacate_refuses_symlink_and_reparse_point() {
        let root = create_test_dir();
        let real_target = root.join("real");
        fs::create_dir(&real_target).unwrap();
        let link = root.join("link");
        create_dir_link(&link, &real_target).unwrap();
        let registry = root.join("purging.json");

        let outcome = try_vacate_directory_with_registry(&link, &registry);
        assert!(matches!(outcome, VacateOutcome::FallbackRequired(_)));
        assert!(fs::symlink_metadata(&link).is_ok());
        assert!(real_target.is_dir());

        #[cfg(windows)]
        let _ = fs::remove_dir(&link);
        #[cfg(not(windows))]
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn vacate_refuses_regular_file() {
        let root = create_test_dir();
        let file = root.join("plain.txt");
        fs::write(&file, b"data").unwrap();
        let registry = root.join("purging.json");

        let outcome = try_vacate_directory_with_registry(&file, &registry);
        assert!(matches!(outcome, VacateOutcome::FallbackRequired(_)));
        assert!(file.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn vacate_refuses_protected_path() {
        let root = create_test_dir();
        let registry = root.join("purging.json");
        #[cfg(windows)]
        let protected = PathBuf::from(r"C:\Windows");
        #[cfg(not(windows))]
        let protected = PathBuf::from("/etc");

        let outcome = try_vacate_directory_with_registry(&protected, &registry);
        assert!(matches!(outcome, VacateOutcome::FallbackRequired(_)));

        let _ = fs::remove_dir_all(&root);
    }
}
