use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub enum EntryKind {
    File,
    Dir { depth: usize },
    Symlink,
}

#[derive(Debug)]
pub struct ScannedEntry {
    pub path: PathBuf,
    pub kind: EntryKind,
    pub file_size: Option<u64>,
    pub modified_time: Option<std::time::SystemTime>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub files: usize,
    pub dirs: usize,
    pub symlinks: usize,
}

impl ScanStats {
    pub fn total_deletable(&self) -> usize {
        self.files + self.dirs + self.symlinks
    }
}

#[derive(Debug)]
pub struct DirBatch {
    pub depth: usize,
    pub entries: Vec<ScannedEntry>,
}

#[derive(Debug)]
pub struct ScanPlan {
    pub files_and_links: Vec<ScannedEntry>,
    pub dirs_by_depth: Vec<DirBatch>,
    pub stats: ScanStats,
}

impl ScanPlan {
    #[cfg(test)]
    pub fn dir_depths_desc(&self) -> Vec<usize> {
        self.dirs_by_depth.iter().map(|batch| batch.depth).collect()
    }

    pub fn apply_filter(
        mut self,
        base_dir: &Path,
        filter: &crate::filter::FilterConfig,
    ) -> ScanPlan {
        if filter.is_empty() {
            return self;
        }

        // Materialized callers have already walked the tree. Apply the same
        // explicit subtree exclusions as the streaming cursor.
        let excluded_ancestor = |entry: &ScannedEntry| {
            !filter.excludes.is_empty()
                && entry
                    .path
                    .ancestors()
                    .skip(1)
                    .take_while(|parent| *parent != base_dir)
                    .any(|parent| filter.excludes_path(parent, base_dir))
        };
        self.files_and_links.retain(|entry| {
            if excluded_ancestor(entry) {
                return false;
            }
            if filter.has_size_filter() && matches!(entry.kind, EntryKind::Symlink) {
                return false;
            }
            let is_file = matches!(entry.kind, EntryKind::File);
            filter.matches_relative(
                &entry.path,
                base_dir,
                is_file,
                entry.file_size,
                entry.modified_time,
            )
        });

        // Filter each depth batch in place (retain) instead of rebuilding
        // every entries vector, then drop batches that became empty.
        for batch in &mut self.dirs_by_depth {
            batch.entries.retain(|entry| {
                if excluded_ancestor(entry) {
                    return false;
                }
                filter.matches_relative(
                    &entry.path,
                    base_dir,
                    false,
                    entry.file_size,
                    entry.modified_time,
                )
            });
        }
        self.dirs_by_depth.retain(|batch| !batch.entries.is_empty());

        // Single pass over the retained entries instead of two filter+count
        // scans of the same (potentially huge) vector.
        let mut files = 0usize;
        let mut symlinks = 0usize;
        for entry in &self.files_and_links {
            match entry.kind {
                EntryKind::File => files += 1,
                EntryKind::Symlink => symlinks += 1,
                EntryKind::Dir { .. } => {}
            }
        }
        self.stats = ScanStats {
            files,
            symlinks,
            dirs: self.dirs_by_depth.iter().map(|b| b.entries.len()).sum(),
        };

        self
    }
}

/// Width-independent depth-first traversal. At most one open directory
/// cursor and one selection bit per ancestor. A deep/invalid branch is an
/// error, never a second attempt that follows a link or reports success.
pub(crate) const DEPTH_LIMIT: usize = 256;
const MATERIALIZED_MAX_ENTRIES: usize = 65_536;
const MATERIALIZED_PATH_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct PlanBudget {
    count: usize,
    bytes: usize,
}
impl PlanBudget {
    fn charge(&mut self, path: &Path) -> io::Result<()> {
        self.count = self.count.saturating_add(1);
        self.bytes = self.bytes.saturating_add(path.as_os_str().len());
        if self.count > MATERIALIZED_MAX_ENTRIES || self.bytes > MATERIALIZED_PATH_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "scan list too large; use streaming traversal",
            ));
        }
        Ok(())
    }
}
pub(crate) fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled by user")
}
pub(crate) fn stop_checkpoint() -> bool {
    crate::stop::wait_if_paused();
    crate::stop::is_stop_requested()
}

/// One listed entry, or a child that could not be opened or inspected. The
/// listing itself stays usable after the latter.
enum Step {
    Entry(ScannedEntry, Option<Cursor>),
    Failed(PathBuf, io::Error),
}

#[cfg(windows)]
struct Cursor {
    dir: std::sync::Arc<crate::winapi::DirHandle>,
    deleting: bool,
    leaf_name: Vec<u16>,
    leaf_is_dir: bool,
    listing: crate::winapi::DirListing,
}
#[cfg(windows)]
impl Cursor {
    fn open(path: &Path, deleting: bool) -> io::Result<Self> {
        Ok(Self {
            dir: if deleting {
                crate::winapi::DirHandle::open_for_delete(path)
                    .or_else(|_| crate::winapi::DirHandle::open(path))?
            } else {
                crate::winapi::DirHandle::open(path)?
            }
            .into(),
            deleting,
            leaf_name: Vec::new(),
            leaf_is_dir: false,
            listing: Default::default(),
        })
    }
    fn next(
        &mut self,
        parent: &Path,
        depth: usize,
        metadata: bool,
        excluded: impl Fn(&Path) -> bool,
    ) -> io::Result<Option<Step>> {
        let Some(raw) = self.listing.next(&self.dir)? else {
            return Ok(None);
        };
        let path = crate::winapi::join_wide(parent, raw.name);
        let skip = excluded(&path);
        let (kind, child) = if raw.is_reparse_point() {
            (EntryKind::Symlink, None)
        } else if raw.is_dir() {
            if !skip && depth >= DEPTH_LIMIT {
                return Ok(Some(Step::Failed(path, depth_limit())));
            }
            (
                EntryKind::Dir { depth },
                if skip {
                    None
                } else {
                    let opened = if self.deleting {
                        self.dir
                            .open_child_for_delete(raw.name)
                            .or_else(|_| self.dir.open_child(raw.name))
                    } else {
                        self.dir.open_child(raw.name)
                    };
                    let dir = match opened {
                        Ok(dir) => dir,
                        Err(err) => return Ok(Some(Step::Failed(path, err))),
                    };
                    Some(Self {
                        dir: dir.into(),
                        deleting: self.deleting,
                        leaf_name: Vec::new(),
                        leaf_is_dir: false,
                        listing: Default::default(),
                    })
                },
            )
        } else {
            (EntryKind::File, None)
        };
        if !matches!(kind, EntryKind::Dir { .. }) {
            self.leaf_name.clear();
            self.leaf_name.extend_from_slice(raw.name);
            self.leaf_is_dir = raw.is_dir();
        }
        // Both size and modification time come directly from the directory
        // listing record without opening each entry.
        let modified_time = if metadata && !skip {
            raw.modified_time()
        } else {
            None
        };
        Ok(Some(Step::Entry(
            ScannedEntry {
                path,
                kind,
                file_size: Some(raw.size),
                modified_time,
            },
            child,
        )))
    }
}

// A long chain is common in generated trees. Keep at most ONE deferred
// directory name per deep ancestor, never an open handle for that child.
// Once all siblings have been visited the parent's fd is closed *before*
// entering the last branch. No fd table preallocation, system-limit changes
// or unsafe syscalls. The Windows handle-relative walker is separate.
#[cfg(not(windows))]
struct Cursor {
    stream: Option<std::fs::ReadDir>,
    tail: Option<(ScannedEntry, std::fs::Metadata)>,
}

#[cfg(not(windows))]
impl Cursor {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            stream: Some(std::fs::read_dir(path)?),
            tail: None,
        })
    }
    fn descend(entry: ScannedEntry, expected: Option<&std::fs::Metadata>) -> Step {
        match Self::open_verified(&entry.path, expected) {
            Ok(child) => Step::Entry(entry, Some(child)),
            Err(err) => Step::Failed(entry.path, err),
        }
    }
    fn open_verified(path: &Path, expected: Option<&std::fs::Metadata>) -> io::Result<Self> {
        let now = std::fs::symlink_metadata(path)?;
        if !now.is_dir() || now.file_type().is_symlink() {
            return Err(io::Error::other("directory changed during scan"));
        }
        #[cfg(unix)]
        if let Some(prior) = expected {
            use std::os::unix::fs::MetadataExt;
            if now.dev() != prior.dev() || now.ino() != prior.ino() {
                return Err(io::Error::other("directory identity changed during scan"));
            }
        }
        #[cfg(not(unix))]
        let _ = expected;
        Self::open(path)
    }
    fn next(
        &mut self,
        _parent: &Path,
        depth: usize,
        metadata: bool,
        excluded: impl Fn(&Path) -> bool,
    ) -> io::Result<Option<Step>> {
        loop {
            let Some(raw) = self.stream.as_mut().and_then(Iterator::next).transpose()? else {
                self.stream = None;
                let Some((entry, prior)) = self.tail.take() else {
                    return Ok(None);
                };
                return Ok(Some(Self::descend(entry, Some(&prior))));
            };
            let path = raw.path();
            let ft = match raw.file_type() {
                Ok(ft) => ft,
                Err(err) => return Ok(Some(Step::Failed(path, err))),
            };
            let skip = excluded(&path);
            let kind = if ft.is_symlink() {
                EntryKind::Symlink
            } else if ft.is_dir() {
                if !skip && depth >= DEPTH_LIMIT {
                    return Ok(Some(Step::Failed(path, depth_limit())));
                }
                EntryKind::Dir { depth }
            } else {
                EntryKind::File
            };
            if matches!(kind, EntryKind::Dir { .. }) && skip {
                return Ok(Some(Step::Entry(
                    ScannedEntry {
                        path,
                        kind,
                        file_size: None,
                        modified_time: None,
                    },
                    None,
                )));
            }
            let deferred = cfg!(unix)
                && matches!(kind, EntryKind::Dir { .. })
                && depth >= 16
                && self.tail.is_none();
            let meta = if (metadata && !skip) || deferred {
                match raw.metadata() {
                    Ok(meta) => Some(meta),
                    Err(err) => return Ok(Some(Step::Failed(path, err))),
                }
            } else {
                None
            };
            let file_size = meta.as_ref().map(|m| m.len());
            let modified_time = meta.as_ref().and_then(|m| m.modified().ok());
            let entry = ScannedEntry {
                path,
                kind,
                file_size,
                modified_time,
            };
            if deferred {
                self.tail = Some((entry, meta.expect("metadata requested")));
                continue;
            }
            if matches!(entry.kind, EntryKind::Dir { .. }) {
                return Ok(Some(Self::descend(entry, None)));
            }
            return Ok(Some(Step::Entry(entry, None)));
        }
    }
}
pub(crate) fn depth_limit() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "directory depth limit reached (256); select a smaller subtree",
    )
}

struct Frame {
    entry: ScannedEntry,
    cursor: Cursor,
    removable: bool,
    /// The listing returned at least one entry.
    populated: bool,
}

/// Visit each selected leaf and then its directory only if all descendants
/// match. No list of siblings, no global set of ancestors and no per-file
/// preallocation. The selected root is returned separately, never emitted.
pub(crate) fn visit_selected(
    root: &Path,
    filter: &crate::filter::FilterConfig,
    need_extra_metadata: bool,
    cancelled: impl Fn() -> bool,
    mut visit: impl FnMut(ScannedEntry) -> io::Result<()>,
) -> io::Result<bool> {
    walk_selected(
        root,
        None,
        filter,
        need_extra_metadata,
        false,
        cancelled,
        |entry, _| visit(entry),
        |path, err| {
            Err(io::Error::new(
                err.kind(),
                format!("{}: {err}", path.display()),
            ))
        },
    )
    .map(|(remove, _)| remove)
}

/// On Windows a directory carries its verified handle; a leaf carries its
/// verified parent and the exact UTF-16 component from that listing.
pub(crate) struct SelectedEntry {
    pub entry: ScannedEntry,
    #[cfg(windows)]
    pub handle: std::sync::Arc<crate::winapi::DirHandle>,
    #[cfg(windows)]
    pub name: Vec<u16>,
    #[cfg(windows)]
    pub is_dir: bool,
}

/// `failed` receives entries that could not be opened; the walk goes on and
/// keeps their parents. Returns whether the caller must still remove the root by path. Windows
/// queues the root itself, so it never needs a path-based final deletion.
pub(crate) fn visit_for_delete(
    root: &Path,
    validated: Option<&Path>,
    filter: &crate::filter::FilterConfig,
    mut visit: impl FnMut(SelectedEntry) -> io::Result<()>,
    mut failed: impl FnMut(&Path, &io::Error),
) -> io::Result<bool> {
    let mut emit = |entry: ScannedEntry, _cursor: &Cursor| {
        #[cfg(windows)]
        let directory = matches!(entry.kind, EntryKind::Dir { .. });
        visit(SelectedEntry {
            entry,
            #[cfg(windows)]
            handle: _cursor.dir.clone(),
            #[cfg(windows)]
            name: if directory {
                Vec::new()
            } else {
                _cursor.leaf_name.clone()
            },
            #[cfg(windows)]
            is_dir: directory || _cursor.leaf_is_dir,
        })
    };
    let (remove, _root) = walk_selected(
        root,
        validated,
        filter,
        false,
        true,
        stop_checkpoint,
        &mut emit,
        |path, err| {
            failed(path, &err);
            Ok(())
        },
    )?;
    #[cfg(windows)]
    if remove {
        emit(_root.entry, &_root.cursor)?;
    }
    Ok(remove && !cfg!(windows))
}

#[allow(clippy::too_many_arguments)]
fn walk_selected(
    root: &Path,
    _validated: Option<&Path>,
    filter: &crate::filter::FilterConfig,
    need_extra_metadata: bool,
    _deleting: bool,
    cancelled: impl Fn() -> bool,
    mut visit: impl FnMut(ScannedEntry, &Cursor) -> io::Result<()>,
    mut failed: impl FnMut(&Path, io::Error) -> io::Result<()>,
) -> io::Result<(bool, Frame)> {
    if cancelled() {
        return Err(interrupted());
    }
    let mut stack = vec![Frame {
        entry: ScannedEntry {
            path: root.to_owned(),
            kind: EntryKind::Dir { depth: 0 },
            file_size: None,
            modified_time: None,
        },
        #[cfg(windows)]
        cursor: Cursor::open(root, _deleting)?,
        #[cfg(not(windows))]
        cursor: Cursor::open(root)?,
        removable: true,
        populated: false,
    }];
    #[cfg(windows)]
    stack[0].cursor.dir.ensure_validated(_validated)?;
    let needs_metadata = need_extra_metadata
        || filter.newer_than.is_some()
        || filter.older_than.is_some()
        || (cfg!(not(windows)) && filter.has_size_filter());
    let has_filter = !filter.is_empty();
    loop {
        if cancelled() {
            return Err(interrupted());
        }
        let depth = stack.len();
        let current = stack.last_mut().expect("at least the root until return");
        if let Some(step) =
            current
                .cursor
                .next(&current.entry.path, depth, needs_metadata, |path| {
                    filter.excludes_path(path, root)
                })?
        {
            let (entry, child) = match step {
                Step::Entry(entry, child) => (entry, child),
                // Removed by someone else since it was listed.
                Step::Failed(_, err) if err.kind() == io::ErrorKind::NotFound => continue,
                Step::Failed(path, err) => {
                    current.removable = false;
                    failed(&path, err)?;
                    continue;
                }
            };
            current.populated = true;
            // A size rule is about files: a link has no size to compare.
            let sizeless = filter.has_size_filter() && matches!(entry.kind, EntryKind::Symlink);
            let selected = !has_filter
                || !sizeless
                    && filter.matches_relative(
                        &entry.path,
                        root,
                        matches!(entry.kind, EntryKind::File),
                        entry.file_size,
                        entry.modified_time,
                    );
            if let Some(cursor) = child {
                stack.push(Frame {
                    entry,
                    cursor,
                    removable: selected,
                    populated: false,
                });
            } else if selected {
                visit(entry, &current.cursor)?;
            } else {
                current.removable = false;
            }
        } else {
            let mut finished = stack.pop().expect("current frame exists");
            // A folder that was empty from the start holds no file of that size.
            finished.removable &= finished.populated || !filter.has_size_filter();

            let Some(parent) = stack.last_mut() else {
                return Ok((finished.removable, finished));
            };
            if finished.removable {
                visit(finished.entry, &finished.cursor)?;
            } else {
                parent.removable = false;
            }
        }
    }
}

/// Compatibility API for callers that explicitly request a Vec. The engine
/// itself never materializes an input tree.
pub fn scan_directory(path: &Path) -> io::Result<Vec<ScannedEntry>> {
    collect_entries(path, None, true)
}

fn collect_entries(
    path: &Path,
    bar: Option<&indicatif::ProgressBar>,
    metadata: bool,
) -> io::Result<Vec<ScannedEntry>> {
    let mut budget = PlanBudget::default();
    let mut entries = Vec::new();
    let mut append = |mut entry: ScannedEntry| -> io::Result<()> {
        budget.charge(&entry.path)?;
        if !metadata {
            entry.file_size = None;
            entry.modified_time = None;
        }
        entries.push(entry);
        if let Some(b) = bar.filter(|_| entries.len().is_multiple_of(512)) {
            b.set_position(entries.len() as u64);
        }
        Ok(())
    };
    let meta = std::fs::symlink_metadata(path)?;
    let kind = if meta.file_type().is_symlink() {
        EntryKind::Symlink
    } else if meta.is_dir() {
        EntryKind::Dir { depth: 0 }
    } else {
        EntryKind::File
    };
    let is_dir = matches!(kind, EntryKind::Dir { .. });
    append(ScannedEntry {
        path: path.to_path_buf(),
        kind,
        file_size: Some(meta.len()),
        modified_time: meta.modified().ok(),
    })?;
    if is_dir {
        visit_selected(path, &Default::default(), metadata, stop_checkpoint, append)?;
    }
    Ok(entries)
}

#[cfg(test)]
fn scan_directory_with_bar(
    path: &Path,
    bar: &indicatif::ProgressBar,
) -> io::Result<Vec<ScannedEntry>> {
    collect_entries(path, Some(bar), true)
}
#[cfg(test)]
fn scan_directory_plan(path: &Path) -> io::Result<ScanPlan> {
    plan(path, true)
}
#[cfg(test)]
fn scan_directory_plan_for_filter(
    path: &Path,
    filter: &crate::filter::FilterConfig,
) -> io::Result<ScanPlan> {
    plan(path, filter.needs_metadata())
}
#[cfg(test)]
fn plan(path: &Path, metadata: bool) -> io::Result<ScanPlan> {
    let mut files_and_links = Vec::new();
    let mut dirs = std::collections::BTreeMap::new();
    let mut stats = ScanStats::default();
    for entry in collect_entries(path, None, metadata)? {
        match entry.kind {
            EntryKind::Dir { depth: 0 } => continue,
            EntryKind::Dir { depth } => {
                stats.dirs += 1;
                dirs.entry(depth).or_insert_with(Vec::new).push(entry);
                continue;
            }
            EntryKind::File => stats.files += 1,
            EntryKind::Symlink => stats.symlinks += 1,
        }
        files_and_links.push(entry);
    }
    let dirs_by_depth = dirs
        .into_iter()
        .rev()
        .map(|(depth, entries)| DirBatch { depth, entries })
        .collect();
    Ok(ScanPlan {
        files_and_links,
        dirs_by_depth,
        stats,
    })
}

/// Kept for source compatibility with library callers handling scan statistics.
pub struct StreamScanResult {
    pub dirs_by_depth: Vec<DirBatch>,
    pub stats: ScanStats,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn create_test_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "zap-scan-test-{}-{id}-{}",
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
    fn excluded_subtree_is_pruned_but_unmatched_parent_is_traversed() {
        let root = create_test_dir();
        for name in ["keep", "search"] {
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join("match.bin"), b"abc").unwrap();
        }
        let filter = crate::filter::FilterConfig {
            includes: vec![glob::Pattern::new("*.bin").unwrap()],
            excludes: vec![glob::Pattern::new("keep").unwrap()],
            min_size: Some(3),
            ..Default::default()
        };
        assert_eq!(
            crate::size::selected_stats(&root, &filter, || false).unwrap(),
            crate::size::TreeStats::file(3)
        );
        let mut paths = Vec::new();
        assert!(!visit_for_delete(
            &root,
            None,
            &filter,
            |selected| {
                #[cfg(windows)]
                assert!(selected.entry.modified_time.is_none());
                paths.push(selected.entry.path);
                Ok(())
            },
            |path, err| panic!("{path:?}: {err}"),
        )
        .unwrap());
        assert_eq!(paths, [root.join("search").join("match.bin")]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn min_size_keeps_folders_that_were_already_empty() {
        let root = create_test_dir();
        fs::create_dir(root.join("empty")).unwrap();
        fs::create_dir(root.join("full")).unwrap();
        fs::write(root.join("full").join("big"), b"abc").unwrap();
        let filter = crate::filter::FilterConfig {
            min_size: Some(3),
            ..Default::default()
        };
        let stats = crate::size::selected_stats(&root, &filter, || false).unwrap();
        assert_eq!((stats.files, stats.dirs), (1, 1));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_scan_directory_returns_all_entries() {
        let temp = create_test_dir();
        File::create(temp.join("a.txt")).unwrap();
        File::create(temp.join("b.txt")).unwrap();
        let sub = temp.join("sub");
        fs::create_dir(&sub).unwrap();
        File::create(sub.join("c.txt")).unwrap();

        let entries = scan_directory(&temp).unwrap();
        assert_eq!(entries.len(), 5); // 3 files + 1 subdir + root
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_scan_plan_classifies_files_and_dirs() {
        let temp = create_test_dir();
        File::create(temp.join("file.txt")).unwrap();
        let sub = temp.join("subdir");
        fs::create_dir(&sub).unwrap();

        let plan = scan_directory_plan(&temp).unwrap();
        assert_eq!(plan.stats.files, 1);
        assert_eq!(plan.stats.dirs, 1);
        assert_eq!(plan.stats.symlinks, 0);
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_scan_plan_root_depth0_not_in_dirs() {
        let temp = create_test_dir();
        let plan = scan_directory_plan(&temp).unwrap();
        assert!(plan.dirs_by_depth.is_empty() || plan.dirs_by_depth.iter().all(|b| b.depth > 0));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_scan_plan_dirs_sorted_deepest_first() {
        let temp = create_test_dir();
        let d1 = temp.join("d1");
        let d2 = d1.join("d2");
        let d3 = d2.join("d3");
        fs::create_dir_all(&d3).unwrap();

        let plan = scan_directory_plan(&temp).unwrap();
        let depths = plan.dir_depths_desc();
        for w in depths.windows(2) {
            assert!(w[0] >= w[1], "dirs should be deepest-first");
        }
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    #[cfg(windows)]
    fn test_scan_directory_junction_classified_as_symlink() {
        let temp = create_test_dir();
        let target = temp.join("target");
        fs::create_dir(&target).unwrap();
        let junction = temp.join("junction");
        let status = std::process::Command::new("cmd")
            .args([
                "/c",
                "mklink",
                "/J",
                junction.to_str().unwrap(),
                target.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(status.status.success());
        let entries = scan_directory(&temp).unwrap();
        let junction_entry = entries.iter().find(|e| e.path == junction);
        assert!(junction_entry.is_some());
        assert!(matches!(junction_entry.unwrap().kind, EntryKind::Symlink));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_scan_directory_file_symlink_classified_as_symlink() {
        let temp = create_test_dir();
        let target_file = temp.join("target.txt");
        File::create(&target_file).unwrap();
        let link = temp.join("link.txt");
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target_file, &link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target_file, &link).unwrap();
        let entries = scan_directory(&temp).unwrap();
        let link_entry = entries.iter().find(|e| e.path == link);
        assert!(link_entry.is_some());
        assert!(matches!(link_entry.unwrap().kind, EntryKind::Symlink));
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_scan_directory_with_bar_returns_same_entries() {
        let temp = create_test_dir();
        File::create(temp.join("a.txt")).unwrap();
        fs::create_dir(temp.join("sub")).unwrap();
        File::create(temp.join("sub/b.txt")).unwrap();
        let plain = scan_directory(&temp).unwrap();
        let bar = indicatif::ProgressBar::new_spinner();
        let with_bar = scan_directory_with_bar(&temp, &bar).unwrap();
        assert_eq!(plain.len(), with_bar.len());
        for (a, b) in plain.iter().zip(with_bar.iter()) {
            assert_eq!(a.path, b.path);
            assert!(std::mem::discriminant(&a.kind) == std::mem::discriminant(&b.kind));
        }
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_scan_plan_filter_removes_excluded_files() {
        use crate::filter::FilterConfig;
        use glob::Pattern;

        let dir = create_test_dir();
        fs::write(dir.join("keep.txt"), b"keep").unwrap();
        fs::write(dir.join("junk.tmp"), b"junk").unwrap();
        fs::create_dir(dir.join("subdir")).unwrap();
        fs::write(dir.join("subdir").join("nested.tmp"), b"nested").unwrap();

        let plan = scan_directory_plan(&dir).unwrap();
        assert_eq!(plan.stats.files, 3);

        let cfg = FilterConfig {
            excludes: vec![Pattern::new("*.tmp").unwrap()],
            ..Default::default()
        };
        let filtered = plan.apply_filter(&dir, &cfg);
        assert_eq!(filtered.stats.files, 1);
        assert_eq!(filtered.stats.dirs, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_plan_filter_drops_empty_dirs_after_file_filtering() {
        use crate::filter::FilterConfig;
        use glob::Pattern;

        let dir = create_test_dir();
        let subdir = dir.join("sub");
        fs::create_dir(&subdir).unwrap();
        fs::write(subdir.join("data.tmp"), b"x").unwrap();

        let plan = scan_directory_plan(&dir).unwrap();
        let cfg = FilterConfig {
            excludes: vec![Pattern::new("**/*.tmp").unwrap()],
            ..Default::default()
        };
        let filtered = plan.apply_filter(&dir, &cfg);
        assert_eq!(filtered.stats.files, 0);
        assert_eq!(filtered.stats.dirs, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_plan_for_name_filters_skips_metadata_collection() {
        use crate::filter::FilterConfig;
        use glob::Pattern;

        let dir = create_test_dir();
        fs::write(dir.join("keep.txt"), b"keep").unwrap();
        let cfg = FilterConfig {
            includes: vec![Pattern::new("*.txt").unwrap()],
            ..Default::default()
        };

        let plan = scan_directory_plan_for_filter(&dir, &cfg).unwrap();
        let file = plan
            .files_and_links
            .iter()
            .find(|entry| entry.path.ends_with("keep.txt"))
            .unwrap();
        assert_eq!(file.file_size, None);
        assert_eq!(file.modified_time, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_plan_for_size_filter_collects_metadata() {
        use crate::filter::FilterConfig;

        let dir = create_test_dir();
        fs::write(dir.join("keep.txt"), b"keep").unwrap();
        let cfg = FilterConfig {
            min_size: Some(1),
            ..Default::default()
        };

        let plan = scan_directory_plan_for_filter(&dir, &cfg).unwrap();
        let file = plan
            .files_and_links
            .iter()
            .find(|entry| entry.path.ends_with("keep.txt"))
            .unwrap();
        assert_eq!(file.file_size, Some(4));
        assert!(file.modified_time.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn iterative_scan_streams_and_stops_without_returning_partial_success() {
        let dir = create_test_dir();
        fs::create_dir(dir.join("sub")).unwrap();
        for n in 0..513 {
            fs::write(dir.join("sub").join(format!("file-{n}")), b"x").unwrap();
        }
        let seen = std::cell::Cell::new(0);
        let result = visit_selected(
            &dir,
            &Default::default(),
            false,
            || seen.get() >= 257,
            |entry| {
                assert!(matches!(entry.kind, EntryKind::File));
                seen.set(seen.get() + 1);
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(seen.get(), 257);
        let mut listed = 0;
        let root = visit_selected(
            &dir,
            &Default::default(),
            false,
            || false,
            |entry| {
                if matches!(entry.kind, EntryKind::Dir { .. }) {
                    assert_eq!(listed, 513);
                }
                listed += 1;
                Ok(())
            },
        )
        .unwrap();
        assert!(root);
        assert_eq!(listed, 514);
        assert_eq!(fs::read_dir(dir.join("sub")).unwrap().count(), 513);
        fs::remove_dir_all(&dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn deep_tail_closes_parent_and_rejects_another_directory_at_the_same_name() {
        let dir = create_test_dir();
        let child = dir.join("branch");
        fs::create_dir(&child).unwrap();
        let old = fs::symlink_metadata(&child).unwrap();
        let mut cursor = Cursor::open(&dir).unwrap();
        let Some(Step::Entry(entry, child_cursor)) =
            cursor.next(&dir, 17, false, |_| false).unwrap()
        else {
            panic!("expected the branch");
        };
        assert!(cursor.stream.is_none() && cursor.tail.is_none());
        drop(child_cursor);
        fs::rename(&child, dir.join("earlier")).unwrap();
        fs::create_dir(&child).unwrap();
        let Step::Failed(_, err) = Cursor::descend(entry, Some(&old)) else {
            panic!("accepted replacement")
        };
        assert_eq!(err.kind(), io::ErrorKind::Other);
        fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn explicit_materialization_is_bounded_by_count_and_byte_budget() {
        let mut plan = PlanBudget::default();
        for _ in 0..MATERIALIZED_MAX_ENTRIES {
            plan.charge(Path::new("x")).unwrap();
        }
        assert!(plan.charge(Path::new("x")).is_err());
        let mut plan = PlanBudget {
            bytes: MATERIALIZED_PATH_BYTES,
            ..Default::default()
        };
        assert!(plan.charge(Path::new("x")).is_err());
    }
    #[test]
    fn traversal_rejects_excessive_depth_instead_of_exhausting_handles() {
        let dir = create_test_dir();
        let mut sub = dir.clone();
        for _ in 0..DEPTH_LIMIT {
            sub.push("a");
        }
        fs::create_dir_all(&sub).unwrap();
        let err =
            visit_selected(&dir, &Default::default(), false, || false, |_| Ok(())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(sub.is_dir());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn max_size_keeps_folders_that_were_already_empty_and_filters_files() {
        let root = create_test_dir();
        fs::create_dir(root.join("empty")).unwrap();
        fs::create_dir(root.join("small_only")).unwrap();
        fs::write(root.join("small_only").join("tiny"), b"ab").unwrap();
        fs::create_dir(root.join("mixed")).unwrap();
        fs::write(root.join("mixed").join("tiny"), b"ab").unwrap();
        fs::write(root.join("mixed").join("large"), b"0123456789").unwrap();

        let filter = crate::filter::FilterConfig {
            max_size: Some(4),
            ..Default::default()
        };
        let stats = crate::size::selected_stats(&root, &filter, || false).unwrap();
        assert_eq!((stats.files, stats.dirs, stats.bytes), (2, 1, 4));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn max_size_does_not_select_symlinks() {
        let root = create_test_dir();
        let target = root.join("small.txt");
        fs::write(&target, b"ab").unwrap();
        let link = root.join("link.txt");
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target, &link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let filter = crate::filter::FilterConfig {
            max_size: Some(100),
            ..Default::default()
        };
        let mut selected = Vec::new();
        let remove_root = visit_selected(
            &root,
            &filter,
            false,
            || false,
            |entry| {
                selected.push(entry.path);
                Ok(())
            },
        )
        .unwrap();
        assert!(!remove_root);
        assert_eq!(selected, [target]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scan_plan_apply_filter_uses_cached_mtime_and_max_size() {
        use std::time::{Duration, SystemTime};

        let base = PathBuf::from("virtual_root");
        let cutoff = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let plan = ScanPlan {
            files_and_links: vec![
                ScannedEntry {
                    path: base.join("match.txt"),
                    kind: EntryKind::File,
                    file_size: Some(8),
                    modified_time: Some(cutoff + Duration::from_secs(10)),
                },
                ScannedEntry {
                    path: base.join("too_big.txt"),
                    kind: EntryKind::File,
                    file_size: Some(32),
                    modified_time: Some(cutoff + Duration::from_secs(10)),
                },
                ScannedEntry {
                    path: base.join("too_old.txt"),
                    kind: EntryKind::File,
                    file_size: Some(8),
                    modified_time: Some(cutoff - Duration::from_secs(10)),
                },
                ScannedEntry {
                    path: base.join("link.txt"),
                    kind: EntryKind::Symlink,
                    file_size: Some(0),
                    modified_time: Some(cutoff + Duration::from_secs(10)),
                },
            ],
            dirs_by_depth: Vec::new(),
            stats: ScanStats {
                files: 3,
                dirs: 0,
                symlinks: 1,
            },
        };
        let filter = crate::filter::FilterConfig {
            max_size: Some(16),
            newer_than: Some(cutoff),
            ..Default::default()
        };
        let filtered = plan.apply_filter(&base, &filter);
        assert_eq!(filtered.stats.files, 1);
        assert_eq!(filtered.stats.symlinks, 0);
        assert_eq!(filtered.files_and_links.len(), 1);
        assert_eq!(filtered.files_and_links[0].path, base.join("match.txt"));
    }
}
