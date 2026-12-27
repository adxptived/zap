//! Shared directory-size helpers used by dry-run, GUI, and batch output.

use std::path::Path;

/// Size and composition of a tree. `entries` counts every file, link and
/// directory including the root itself — the same unit the deletion
/// progress counter uses, so `removed / entries` is a percentage — and is
/// always `files + dirs + links`. Links (symlinks, junctions) are counted,
/// never followed, and add no bytes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TreeStats {
    pub bytes: u64,
    pub entries: u64,
    pub files: u64,
    pub dirs: u64,
    pub links: u64,
}

impl TreeStats {
    pub fn file(bytes: u64) -> Self {
        Self {
            bytes,
            entries: 1,
            files: 1,
            ..Self::default()
        }
    }

    pub fn dir() -> Self {
        Self {
            entries: 1,
            dirs: 1,
            ..Self::default()
        }
    }

    pub fn link() -> Self {
        Self {
            entries: 1,
            links: 1,
            ..Self::default()
        }
    }
}

impl std::ops::Add for TreeStats {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_add(other.bytes),
            entries: self.entries.saturating_add(other.entries),
            files: self.files.saturating_add(other.files),
            dirs: self.dirs.saturating_add(other.dirs),
            links: self.links.saturating_add(other.links),
        }
    }
}

impl std::ops::AddAssign for TreeStats {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

/// Size and entry count of `path`. On Windows sizes come from the directory
/// listing itself, so no file is opened — `metadata()` per file costs about
/// as much kernel time as deleting it.
pub fn tree_stats(path: &Path) -> TreeStats {
    tree_stats_until(path, &|| false)
}

/// Optional badge estimates never publish a cancelled prefix as a total.
pub fn tree_stats_until(path: &Path, cancelled: &(impl Fn() -> bool + Sync)) -> TreeStats {
    try_tree_stats_until(path, cancelled).unwrap_or_default()
}

pub fn try_tree_stats_until(
    path: &Path,
    cancelled: &(impl Fn() -> bool + Sync),
) -> std::io::Result<TreeStats> {
    if cancelled() {
        return Err(crate::scan::interrupted());
    }
    let meta = std::fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(TreeStats::link());
        }
    }
    if meta.file_type().is_symlink() {
        return Ok(TreeStats::link());
    }
    if !meta.is_dir() {
        return Ok(TreeStats::file(if meta.is_file() { meta.len() } else { 0 }));
    }
    selected_stats(path, &Default::default(), cancelled)
}

pub(crate) fn selected_stats(
    root: &Path,
    filter: &crate::filter::FilterConfig,
    cancelled: impl Fn() -> bool + Sync,
) -> std::io::Result<TreeStats> {
    #[cfg(windows)]
    if filter.is_empty() {
        let handle = crate::winapi::DirHandle::open(root)?;
        return whole_tree_stats(&handle, root, 1, &cancelled);
    }
    use crate::scan::EntryKind;
    let mut stats = TreeStats::default();
    let remove_root = crate::scan::visit_selected(root, filter, false, &cancelled, |entry| {
        let bytes = match entry.file_size {
            None if matches!(entry.kind, EntryKind::File) => {
                Some(std::fs::symlink_metadata(&entry.path)?.len())
            }
            known => known,
        };
        stats += stat_entry(&entry.kind, bytes);
        Ok(())
    })?;
    if cancelled() {
        return Err(crate::scan::interrupted());
    }
    if remove_root {
        stats += TreeStats::dir();
    }
    Ok(stats)
}

fn stat_entry(kind: &crate::scan::EntryKind, bytes: Option<u64>) -> TreeStats {
    match kind {
        crate::scan::EntryKind::File => TreeStats::file(bytes.unwrap_or(0)),
        crate::scan::EntryKind::Symlink => TreeStats::link(),
        crate::scan::EntryKind::Dir { .. } => TreeStats::dir(),
    }
}

/// Unfiltered totals: sibling folders are listed in parallel in the current
/// Rayon pool. `depth` is the depth of the children, as in `scan`.
#[cfg(windows)]
fn whole_tree_stats(
    dir: &crate::winapi::DirHandle,
    path: &Path,
    depth: usize,
    cancelled: &(impl Fn() -> bool + Sync),
) -> std::io::Result<TreeStats> {
    use rayon::prelude::*;
    // Deeper levels run without recursion, so a long chain cannot exhaust
    // a worker's stack.
    const PARALLEL_DEPTH: usize = 32;
    let at = |path: &Path, err: std::io::Error| {
        std::io::Error::new(err.kind(), format!("{}: {err}", path.display()))
    };
    if cancelled() {
        return Err(crate::scan::interrupted());
    }
    if depth > PARALLEL_DEPTH {
        let mut stats = TreeStats::dir();
        crate::scan::visit_selected(path, &Default::default(), false, cancelled, |entry| {
            if matches!(entry.kind, crate::scan::EntryKind::Dir { depth: inner }
                if inner + depth > crate::scan::DEPTH_LIMIT)
            {
                return Err(at(&entry.path, crate::scan::depth_limit()));
            }
            stats += stat_entry(&entry.kind, entry.file_size);
            Ok(())
        })?;
        return Ok(stats);
    }
    let mut stats = TreeStats::dir();
    let mut folders: Vec<Vec<u16>> = Vec::new();
    let mut stopped = false;
    dir.for_each_entry_while(|raw| {
        if raw.is_reparse_point() {
            stats += TreeStats::link();
        } else if raw.is_dir() {
            folders.push(raw.name.to_vec());
        } else {
            stats += TreeStats::file(raw.size);
        }
        stopped = cancelled();
        !stopped
    })
    .map_err(|err| at(path, err))?;
    if stopped {
        return Err(crate::scan::interrupted());
    }
    let below = folders
        .par_iter()
        .map(|name| {
            let child = crate::winapi::join_wide(path, name);
            match dir.open_child(name) {
                Ok(handle) => whole_tree_stats(&handle, &child, depth + 1, cancelled),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(TreeStats::default()),
                Err(err) => Err(at(&child, err)),
            }
        })
        .try_reduce(TreeStats::default, |a, b| Ok(a + b))?;
    Ok(stats + below)
}

pub fn dir_size_recursive(path: &Path) -> u64 {
    tree_stats(path).bytes
}

pub fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    const TB: u64 = 1024 * GB;

    if bytes >= TB {
        format!("{:.2} TB", bytes as f64 / TB as f64)
    } else if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "zap-size-test-{}-{id}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn test_tree_stats_counts_bytes_and_entries() {
        let root = temp_dir();
        fs::write(root.join("a.bin"), vec![1u8; 10]).unwrap();
        let sub = root.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("b.bin"), vec![2u8; 20]).unwrap();

        let stats = tree_stats(&root);
        // root + a.bin + sub + b.bin
        assert_eq!(
            stats,
            TreeStats {
                bytes: 30,
                entries: 4,
                files: 2,
                dirs: 2,
                links: 0,
            }
        );
        assert_eq!(dir_size_recursive(&root), 30);
        assert_eq!(tree_stats(&root.join("a.bin")), TreeStats::file(10));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(windows)]
    fn test_tree_stats_counts_junctions_as_links_without_following() {
        let root = temp_dir();
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("big.bin"), vec![0u8; 100]).unwrap();
        let tree = root.join("tree");
        fs::create_dir(&tree).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(tree.join("link"))
            .arg(&target)
            .output()
            .unwrap();
        assert!(status.status.success());

        let stats = tree_stats(&tree);
        assert_eq!(
            (stats.dirs, stats.links, stats.files, stats.bytes),
            (1, 1, 0, 0)
        );

        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod stability_tests {
    use super::*;
    #[test]
    fn stats_saturate_on_overflow() {
        let huge = TreeStats::file(u64::MAX) + TreeStats::file(1);
        assert_eq!((huge.bytes, huge.files), (u64::MAX, 2));
    }
    #[test]
    fn cancelled_pass_never_exposes_a_partial_total() {
        let path = std::env::temp_dir().join("zap-should-not-look-here");
        let err = try_tree_stats_until(&path, &|| true).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(tree_stats_until(&path, &|| true), TreeStats::default());
    }
}
