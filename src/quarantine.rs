//! Optional local quarantine (`.zap-quarantine`) on the same local drive.
//!
//! Moves files or directories into `<quarantine_root>/<id>/payload` using a
//! same-volume atomic rename and writes `<quarantine_root>/<id>/metadata.json`
//! so entries can be listed, restored without overwriting, or purged safely.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::instant_vacate::{
    is_plain_directory, is_reparse_or_symlink, now_unix_secs, random_hex_16, rename_same_volume,
    write_json_atomic,
};

const QUARANTINE_DIR_NAME: &str = ".zap-quarantine";
const PAYLOAD_NAME: &str = "payload";
const METADATA_NAME: &str = "metadata.json";
const SECONDS_PER_DAY: u64 = 86_400;

/// Metadata for a single quarantined file or directory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuarantineEntry {
    pub id: String,
    pub original_path: PathBuf,
    pub payload_path: PathBuf,
    pub metadata_path: PathBuf,
    pub quarantined_at_unix: u64,
    pub size_bytes: u64,
    pub is_dir: bool,
}

/// Quarantine `path` into `<volume_root>\.zap-quarantine`, falling back to a
/// sibling `.zap-quarantine` directory if the volume root is not writable.
pub fn quarantine_path(path: &Path) -> io::Result<QuarantineEntry> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse_or_symlink(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to quarantine symlink or reparse point: {}",
                path.display()
            ),
        ));
    }
    let validated = crate::protect::validate_delete_target(path, false)?;
    let canonical = validated.canonical.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to quarantine symlink or reparse point: {}",
                path.display()
            ),
        )
    })?;

    let volume_quarantine = volume_root_for(&canonical).map(|root| root.join(QUARANTINE_DIR_NAME));
    let sibling_quarantine = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(QUARANTINE_DIR_NAME),
        _ => canonical
            .parent()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("refusing to quarantine filesystem root: {}", path.display()),
                )
            })?
            .join(QUARANTINE_DIR_NAME),
    };

    if let Some(vol_root) = volume_quarantine {
        match quarantine_path_into(path, &vol_root) {
            Ok(entry) => return Ok(entry),
            Err(err) if is_unwritable_root_error(&err) => {}
            Err(err) => return Err(err),
        }
    }

    quarantine_path_into(path, &sibling_quarantine)
}

/// Quarantine `path` into the explicit `quarantine_root` directory.
///
/// Refuses symlinks/reparse points, filesystem roots, and protected paths.
pub fn quarantine_path_into(path: &Path, quarantine_root: &Path) -> io::Result<QuarantineEntry> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse_or_symlink(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to quarantine symlink or reparse point: {}",
                path.display()
            ),
        ));
    }

    let validated = crate::protect::validate_delete_target(path, false)?;
    let canonical = validated.canonical.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to quarantine symlink or reparse point: {}",
                path.display()
            ),
        )
    })?;

    if canonical.parent().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to quarantine filesystem root: {}", path.display()),
        ));
    }

    // Refuse moving a directory into itself.
    if let (Ok(abs_path), Ok(abs_root)) = (
        std::path::absolute(path),
        std::path::absolute(quarantine_root),
    ) {
        if abs_root.starts_with(&abs_path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "quarantine root cannot be inside the target path",
            ));
        }
    }

    let is_dir = meta.is_dir();
    let size_bytes = if is_dir {
        crate::size::tree_stats(path).bytes
    } else if meta.is_file() {
        meta.len()
    } else {
        0
    };

    fs::create_dir_all(quarantine_root)?;
    if !is_plain_directory(quarantine_root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "quarantine root is not a plain directory: {}",
                quarantine_root.display()
            ),
        ));
    }

    let now_unix = now_unix_secs();
    let mut created = None;
    for _ in 0..8 {
        let id = format!("{now_unix}-{}", random_hex_16());
        let entry_dir = quarantine_root.join(&id);
        match fs::create_dir(&entry_dir) {
            Ok(()) => {
                created = Some((id, entry_dir));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some((id, entry_dir)) = created else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate unique quarantine entry directory",
        ));
    };

    let payload_path = entry_dir.join(PAYLOAD_NAME);
    let metadata_path = entry_dir.join(METADATA_NAME);

    if let Err(err) = rename_same_volume(path, &payload_path) {
        let _ = fs::remove_dir(&entry_dir);
        return Err(err);
    }

    let entry = QuarantineEntry {
        id,
        original_path: path.to_path_buf(),
        payload_path,
        metadata_path: metadata_path.clone(),
        quarantined_at_unix: now_unix,
        size_bytes,
        is_dir,
    };

    if let Err(err) = write_json_atomic(&metadata_path, &entry) {
        if rename_same_volume(&entry.payload_path, path).is_ok() {
            let _ = fs::remove_dir(&entry_dir);
        }
        return Err(err);
    }

    Ok(entry)
}

/// List all valid quarantine entries under `quarantine_root`.
pub fn list_quarantined(quarantine_root: &Path) -> Vec<QuarantineEntry> {
    if !is_plain_directory(quarantine_root) {
        return Vec::new();
    }
    let Ok(read_dir) = fs::read_dir(quarantine_root) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let entry_dir = item.path();
        if !is_plain_directory(&entry_dir) {
            continue;
        }
        let meta_path = entry_dir.join(METADATA_NAME);
        let Ok(meta_file_meta) = fs::symlink_metadata(&meta_path) else {
            continue;
        };
        if is_reparse_or_symlink(&meta_file_meta) || !meta_file_meta.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&meta_path) else {
            continue;
        };
        let Ok(entry) = serde_json::from_slice::<QuarantineEntry>(&bytes) else {
            continue;
        };
        if entry.payload_path != entry_dir.join(PAYLOAD_NAME) || entry.metadata_path != meta_path {
            continue;
        }
        if fs::symlink_metadata(&entry.payload_path).is_ok() {
            entries.push(entry);
        }
    }

    entries.sort_by(|a, b| {
        a.quarantined_at_unix
            .cmp(&b.quarantined_at_unix)
            .then_with(|| a.id.cmp(&b.id))
    });
    entries
}

/// Return entries whose age at `now_unix` is at least `remind_days` days.
pub fn expired_entries(
    entries: &[QuarantineEntry],
    remind_days: u32,
    now_unix: u64,
) -> Vec<QuarantineEntry> {
    let threshold_secs = u64::from(remind_days).saturating_mul(SECONDS_PER_DAY);
    entries
        .iter()
        .filter(|entry| {
            now_unix >= entry.quarantined_at_unix
                && (now_unix - entry.quarantined_at_unix) >= threshold_secs
        })
        .cloned()
        .collect()
}

/// Restore a quarantined entry back to its `original_path`.
///
/// Refuses to overwrite if anything (including a broken symlink) already exists
/// at `entry.original_path`. Removes the quarantine entry directory after restoring.
pub fn restore_entry(entry: &QuarantineEntry) -> io::Result<()> {
    let payload_meta = fs::symlink_metadata(&entry.payload_path)?;
    if is_reparse_or_symlink(&payload_meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to restore symlink or reparse point payload: {}",
                entry.payload_path.display()
            ),
        ));
    }

    if fs::symlink_metadata(&entry.original_path).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "refusing to overwrite existing path: {}",
                entry.original_path.display()
            ),
        ));
    }

    if let Some(parent) = entry
        .original_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
        if !is_plain_directory(parent) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "refusing to restore into symlink or non-directory parent: {}",
                    parent.display()
                ),
            ));
        }
    }

    rename_same_volume(&entry.payload_path, &entry.original_path)?;

    let _ = fs::remove_file(&entry.metadata_path);
    if let Some(entry_dir) = entry.payload_path.parent() {
        let _ = fs::remove_dir(entry_dir);
    }

    Ok(())
}

/// Permanently delete a quarantined entry's payload and metadata directory
/// without ever following symlinks or reparse points.
pub fn purge_entry(entry: &QuarantineEntry) -> io::Result<()> {
    let Some(entry_dir) = entry
        .payload_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "quarantine entry has invalid payload path: {}",
                entry.payload_path.display()
            ),
        ));
    };

    if entry.metadata_path.parent() != Some(entry_dir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "quarantine metadata path is outside entry directory: {}",
                entry.metadata_path.display()
            ),
        ));
    }

    if let Ok(meta) = fs::symlink_metadata(entry_dir) {
        if !meta.is_dir() || is_reparse_or_symlink(&meta) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "quarantine entry directory is not a plain directory: {}",
                    entry_dir.display()
                ),
            ));
        }
        crate::protect::validate_delete_target(entry_dir, false)?;
    }

    remove_tree_no_follow(&entry.payload_path)?;
    remove_tree_no_follow(&entry.metadata_path)?;
    remove_tree_no_follow(entry_dir)?;

    Ok(())
}

fn volume_root_for(canonical: &Path) -> Option<PathBuf> {
    let mut root = PathBuf::new();
    let mut saw_root = false;
    for comp in canonical.components() {
        match comp {
            Component::Prefix(prefix) => {
                root.push(prefix.as_os_str());
            }
            Component::RootDir => {
                root.push(comp.as_os_str());
                saw_root = true;
                break;
            }
            _ => break,
        }
    }
    if saw_root {
        Some(root)
    } else {
        None
    }
}

fn is_unwritable_root_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    )
}

/// Recursively remove `path` without ever following symlinks or reparse points.
fn remove_tree_no_follow(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };

    if is_reparse_or_symlink(&meta) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & crate::winapi::FILE_ATTRIBUTE_DIRECTORY != 0 {
                return remove_dir_with_readonly_retry(path);
            }
        }
        return remove_file_with_readonly_retry(path);
    }

    if meta.is_dir() {
        for child in fs::read_dir(path)? {
            let child = child?;
            remove_tree_no_follow(&child.path())?;
        }
        remove_dir_with_readonly_retry(path)
    } else {
        remove_file_with_readonly_retry(path)
    }
}

fn remove_file_with_readonly_retry(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            let _ = crate::delete::set_writable(path);
            fs::remove_file(path)
        }
        Err(err) => Err(err),
    }
}

fn remove_dir_with_readonly_retry(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            let _ = crate::delete::set_writable(path);
            fs::remove_dir(path)
        }
        Err(err) => Err(err),
    }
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
            "zap-quarantine-test-{pid}-{id}-{:016x}",
            rand::random::<u64>()
        ));
        fs::create_dir(&dir).expect("create test dir");
        dir
    }

    fn create_dir_link(link: &Path, target: &Path) -> io::Result<()> {
        #[cfg(windows)]
        {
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
    fn quarantine_file_and_dir_then_list() {
        let root = create_test_dir();
        let qroot = root.join(".zap-quarantine");

        let file = root.join("notes.txt");
        fs::write(&file, b"hello world").unwrap();

        let dir = root.join("folder");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("inner.bin"), vec![42u8; 128]).unwrap();

        let file_entry = quarantine_path_into(&file, &qroot).unwrap();
        assert!(!file.exists());
        assert!(!file_entry.is_dir);
        assert_eq!(file_entry.size_bytes, 11);
        assert_eq!(file_entry.original_path, file);
        assert!(file_entry.payload_path.is_file());
        assert!(file_entry.metadata_path.is_file());

        let dir_entry = quarantine_path_into(&dir, &qroot).unwrap();
        assert!(!dir.exists());
        assert!(dir_entry.is_dir);
        assert_eq!(dir_entry.size_bytes, 128);
        assert_eq!(dir_entry.original_path, dir);
        assert!(dir_entry.payload_path.is_dir());
        assert!(dir_entry.payload_path.join("inner.bin").is_file());

        let listed = list_quarantined(&qroot);
        assert_eq!(listed.len(), 2);
        assert!(listed.contains(&file_entry));
        assert!(listed.contains(&dir_entry));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn expired_entries_filters_by_remind_days() {
        let mk = |id: &str, ts: u64| QuarantineEntry {
            id: id.to_string(),
            original_path: PathBuf::from(format!("/tmp/{id}")),
            payload_path: PathBuf::from(format!("/tmp/.q/{id}/payload")),
            metadata_path: PathBuf::from(format!("/tmp/.q/{id}/metadata.json")),
            quarantined_at_unix: ts,
            size_bytes: 0,
            is_dir: false,
        };

        let now = 10 * SECONDS_PER_DAY;
        let entries = vec![
            mk("old", 2 * SECONDS_PER_DAY),     // 8 days old -> expired
            mk("exact", 3 * SECONDS_PER_DAY),   // 7 days old -> expired
            mk("fresh", 4 * SECONDS_PER_DAY),   // 6 days old -> not expired
            mk("future", 12 * SECONDS_PER_DAY), // clock skew -> not expired
        ];

        let expired = expired_entries(&entries, 7, now);
        let ids: Vec<&str> = expired.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["old", "exact"]);
    }

    #[test]
    fn restore_moves_back_and_removes_entry_dir() {
        let root = create_test_dir();
        let qroot = root.join(".zap-quarantine");
        let file = root.join("doc.txt");
        fs::write(&file, b"important").unwrap();

        let entry = quarantine_path_into(&file, &qroot).unwrap();
        let entry_dir = entry.payload_path.parent().unwrap().to_path_buf();
        assert!(!file.exists());

        restore_entry(&entry).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"important");
        assert!(!entry_dir.exists());
        assert!(list_quarantined(&qroot).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_refuses_to_overwrite_existing_path() {
        let root = create_test_dir();
        let qroot = root.join(".zap-quarantine");
        let file = root.join("conflict.txt");
        fs::write(&file, b"original").unwrap();

        let entry = quarantine_path_into(&file, &qroot).unwrap();
        // Recreate a new file at original_path.
        fs::write(&file, b"replacement").unwrap();

        let err = restore_entry(&entry).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&file).unwrap(), b"replacement");
        assert!(entry.payload_path.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn purge_deletes_payload_and_metadata_without_following_inner_links() {
        let root = create_test_dir();
        let qroot = root.join(".zap-quarantine");

        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let outside_file = outside.join("keep.txt");
        fs::write(&outside_file, b"do not delete").unwrap();

        let target = root.join("to_purge");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("a.txt"), b"bye").unwrap();
        create_dir_link(&target.join("escape"), &outside).unwrap();

        let entry = quarantine_path_into(&target, &qroot).unwrap();
        let entry_dir = entry.payload_path.parent().unwrap().to_path_buf();
        assert!(entry_dir.is_dir());

        purge_entry(&entry).unwrap();
        assert!(!entry_dir.exists());
        assert!(list_quarantined(&qroot).is_empty());
        // The external target of the inner link must remain untouched.
        assert_eq!(fs::read(&outside_file).unwrap(), b"do not delete");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn quarantine_refuses_symlink_and_protected_paths() {
        let root = create_test_dir();
        let qroot = root.join(".zap-quarantine");

        let real = root.join("real");
        fs::create_dir(&real).unwrap();
        let link = root.join("link");
        create_dir_link(&link, &real).unwrap();

        let err = quarantine_path_into(&link, &qroot).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(fs::symlink_metadata(&link).is_ok());

        #[cfg(windows)]
        let protected = PathBuf::from(r"C:\Windows");
        #[cfg(not(windows))]
        let protected = PathBuf::from("/etc");
        assert!(quarantine_path_into(&protected, &qroot).is_err());

        #[cfg(windows)]
        let _ = fs::remove_dir(&link);
        #[cfg(not(windows))]
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn purge_refuses_tampered_metadata_outside_entry_dir() {
        let root = create_test_dir();
        let entry_dir = root.join("entry-1");
        fs::create_dir(&entry_dir).unwrap();
        let payload = entry_dir.join(PAYLOAD_NAME);
        fs::write(&payload, b"data").unwrap();
        let outside = root.join("innocent.txt");
        fs::write(&outside, b"keep").unwrap();

        let tampered = QuarantineEntry {
            id: "entry-1".to_string(),
            original_path: root.join("orig.txt"),
            payload_path: payload.clone(),
            metadata_path: outside.clone(),
            quarantined_at_unix: 1,
            size_bytes: 4,
            is_dir: false,
        };

        let err = purge_entry(&tampered).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert!(payload.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_refuses_symlink_parent_directory() {
        let root = create_test_dir();
        let qroot = root.join(".zap-quarantine");
        let real_dir = root.join("real_parent");
        fs::create_dir(&real_dir).unwrap();
        let link_parent = root.join("link_parent");
        create_dir_link(&link_parent, &real_dir).unwrap();

        let file = root.join("item.txt");
        fs::write(&file, b"secret").unwrap();
        let mut entry = quarantine_path_into(&file, &qroot).unwrap();
        entry.original_path = link_parent.join("item.txt");

        let err = restore_entry(&entry).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(entry.payload_path.is_file());
        assert!(!real_dir.join("item.txt").exists());

        #[cfg(windows)]
        let _ = fs::remove_dir(&link_parent);
        #[cfg(not(windows))]
        let _ = fs::remove_file(&link_parent);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_quarantined_ignores_tampered_payload_path() {
        let root = create_test_dir();
        let qroot = root.join(".zap-quarantine");
        let entry_dir = qroot.join("fake-1");
        fs::create_dir_all(&entry_dir).unwrap();
        let outside = root.join("outside.txt");
        fs::write(&outside, b"outside").unwrap();

        let tampered = QuarantineEntry {
            id: "fake-1".to_string(),
            original_path: outside.clone(),
            payload_path: outside,
            metadata_path: entry_dir.join(METADATA_NAME),
            quarantined_at_unix: 1,
            size_bytes: 7,
            is_dir: false,
        };
        write_json_atomic(&tampered.metadata_path, &tampered).unwrap();

        assert!(list_quarantined(&qroot).is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
