use super::*;

/// Deletion mode being previewed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum PreviewMode {
    #[default]
    Permanent,
    Recycle,
    OnlyEmpty,
}

/// An inaccessible directory or entry encountered while scanning during preview.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct PreviewError {
    pub path: PathBuf,
    pub message: String,
}

/// A target path that a real deletion run would refuse (protected path,
/// filesystem root, ambiguous Windows spelling, symlink/reparse point in
/// recycle mode, or unsupported entry type).
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct RefusedPath {
    pub path: PathBuf,
    pub reason: String,
}

/// Detailed preview report for one or more target paths.
///
/// Unlike the legacy `TreeStats`-only preview, scanning continues past
/// inaccessible subdirectories (recording them in `preview_errors` and
/// `inaccessible_paths`) and explicitly records any targets that a real run
/// would refuse (`would_refuse` and `refused_paths`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub struct PreviewReport {
    pub stats: TreeStats,
    pub preview_errors: Vec<PreviewError>,
    pub inaccessible_paths: Vec<PathBuf>,
    pub refused_paths: Vec<RefusedPath>,
    pub would_refuse: bool,
}

#[allow(dead_code)]
impl PreviewReport {
    pub fn is_complete(&self) -> bool {
        self.preview_errors.is_empty() && !self.would_refuse
    }

    pub fn record_inaccessible(&mut self, path: PathBuf, err: &io::Error) {
        self.preview_errors.push(PreviewError {
            path: path.clone(),
            message: err.to_string(),
        });
        self.inaccessible_paths.push(path);
    }

    pub fn record_refused(&mut self, path: PathBuf, reason: impl Into<String>) {
        self.refused_paths.push(RefusedPath {
            path,
            reason: reason.into(),
        });
        self.would_refuse = true;
    }

    pub fn merge(&mut self, other: PreviewReport) {
        self.stats += other.stats;
        self.preview_errors.extend(other.preview_errors);
        self.inaccessible_paths.extend(other.inaccessible_paths);
        self.refused_paths.extend(other.refused_paths);
        self.would_refuse |= other.would_refuse;
    }
}

fn is_reparse_or_symlink(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

#[allow(dead_code)]
fn is_refusal_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
    ) || (err.kind() == io::ErrorKind::PermissionDenied
        && err.to_string().contains("refusing to delete"))
}

/// Check whether a real run with `mode` and `allow_dangerous` would refuse
/// `path`. Returns `Some(reason)` when the real run would refuse the target
/// (filesystem root, protected path, ambiguous Windows spelling, symlink or
/// reparse point in recycle mode, or unsupported entry kind).
#[allow(dead_code)]
pub fn check_refusal(path: &Path, mode: PreviewMode, allow_dangerous: bool) -> Option<String> {
    #[cfg(not(windows))]
    if mode == PreviewMode::Recycle {
        return Some("Recycle Bin is available only on Windows; nothing was removed".to_owned());
    }
    match validate_delete_target(path, allow_dangerous) {
        Ok(target) => {
            #[cfg(windows)]
            if mode == PreviewMode::Recycle {
                if let Err(err) = super::ensure_recyclable(&target.metadata) {
                    return Some(err.to_string());
                }
            }
            if !is_reparse_or_symlink(&target.metadata)
                && !target.metadata.is_file()
                && !target.metadata.is_dir()
            {
                return Some(format!("unsupported filesystem entry: {}", path.display()));
            }
            None
        }
        Err(err) if is_refusal_error(&err) => Some(err.to_string()),
        Err(_) => None,
    }
}

/// Preview a single path with resilient directory scanning and explicit
/// refusal reporting.
///
/// Only user cancellation (`ErrorKind::Interrupted`) aborts the preview.
/// Inaccessible subdirectories are recorded in `preview_errors` /
/// `inaccessible_paths` and scanning continues across all remaining siblings.
/// Targets that a real run would refuse are recorded in `refused_paths` with
/// `would_refuse = true`.
#[allow(dead_code)]
pub fn preview_path_detailed(
    path: &Path,
    filter: &FilterConfig,
    mode: PreviewMode,
    allow_dangerous: bool,
) -> io::Result<PreviewReport> {
    if crate::scan::stop_checkpoint() {
        return Err(crate::scan::interrupted());
    }
    let mut report = PreviewReport::default();

    #[cfg(not(windows))]
    if mode == PreviewMode::Recycle {
        report.record_refused(
            path.to_path_buf(),
            "Recycle Bin is available only on Windows; nothing was removed",
        );
        return Ok(report);
    }

    let metadata = match validate_delete_target(path, allow_dangerous) {
        Ok(target) => target.metadata,
        Err(err) => {
            if is_refusal_error(&err) {
                report.record_refused(path.to_path_buf(), err.to_string());
            } else {
                report.record_inaccessible(path.to_path_buf(), &err);
            }
            return Ok(report);
        }
    };

    #[cfg(windows)]
    if mode == PreviewMode::Recycle {
        if let Err(err) = super::ensure_recyclable(&metadata) {
            report.record_refused(path.to_path_buf(), err.to_string());
            return Ok(report);
        }
    }

    if mode == PreviewMode::OnlyEmpty {
        if is_reparse_or_symlink(&metadata) || !metadata.is_dir() {
            return Ok(report);
        }
        match std::fs::read_dir(path) {
            Ok(mut entries) => match entries.next().transpose() {
                Ok(Some(_)) => {}
                Ok(None) => report.stats = TreeStats::dir(),
                Err(err) => report.record_inaccessible(path.to_path_buf(), &err),
            },
            Err(err) => report.record_inaccessible(path.to_path_buf(), &err),
        }
        return Ok(report);
    }

    let empty_filter = FilterConfig::default();
    let effective_filter = if mode == PreviewMode::Recycle {
        &empty_filter
    } else {
        filter
    };

    if is_reparse_or_symlink(&metadata) {
        if link_matches(path, &metadata, effective_filter) {
            report.stats = TreeStats::link();
        }
        return Ok(report);
    }
    if metadata.is_file() {
        let base = path.parent().unwrap_or_else(|| Path::new(""));
        let kept = !effective_filter.is_empty()
            && !effective_filter.matches_relative(
                path,
                base,
                true,
                Some(metadata.len()),
                metadata.modified().ok(),
            );
        if !kept {
            report.stats = TreeStats::file(metadata.len());
        }
        return Ok(report);
    }
    if !metadata.is_dir() {
        report.record_refused(
            path.to_path_buf(),
            format!("unsupported filesystem entry: {}", path.display()),
        );
        return Ok(report);
    }

    scan_dir_resilient(path, effective_filter, false, &mut report)?;
    Ok(report)
}

/// Preview multiple target paths, continuing past refused or inaccessible
/// targets and combining stats, inaccessible paths, and refusals into one
/// [`PreviewReport`].
#[allow(dead_code)]
pub fn preview_paths(
    paths: &[PathBuf],
    filter: &FilterConfig,
    mode: PreviewMode,
    allow_dangerous: bool,
) -> io::Result<PreviewReport> {
    let mut combined = PreviewReport::default();
    for path in paths {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        let one = preview_path_detailed(path, filter, mode, allow_dangerous)?;
        combined.merge(one);
    }
    Ok(combined)
}

/// Preview a deletion without changing anything: what deleting `path`
/// would remove, with the same validation as a real run (filesystem roots,
/// protected paths) and the same filter semantics — filtered-out files are
/// kept, and so is every directory that still holds one. Links are counted
/// as links and never followed.
///
/// Inaccessible subdirectories are skipped rather than aborting the preview so
/// remaining directories are still counted.
pub fn preview_path(
    path: &Path,
    filter: &FilterConfig,
    allow_dangerous: bool,
) -> io::Result<TreeStats> {
    if crate::scan::stop_checkpoint() {
        return Err(crate::scan::interrupted());
    }
    let metadata = validate_delete_target(path, allow_dangerous)?.metadata;
    if is_reparse_or_symlink(&metadata) {
        return Ok(if link_matches(path, &metadata, filter) {
            TreeStats::link()
        } else {
            TreeStats::default()
        });
    }
    if metadata.is_file() {
        let base = path.parent().unwrap_or_else(|| Path::new(""));
        let kept = !filter.is_empty()
            && !filter.matches_relative(
                path,
                base,
                true,
                Some(metadata.len()),
                metadata.modified().ok(),
            );
        return Ok(if kept {
            TreeStats::default()
        } else {
            TreeStats::file(metadata.len())
        });
    }
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unsupported filesystem entry: {}", path.display()),
        ));
    }
    let mut report = PreviewReport::default();
    scan_dir_resilient(path, filter, true, &mut report)?;
    Ok(report.stats)
}

/// Recycling refuses links and is Windows-only; its preview must say so too.
pub fn preview_recycle(path: &Path, allow_dangerous: bool) -> io::Result<TreeStats> {
    #[cfg(not(windows))]
    {
        let _ = (path, allow_dangerous);
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Recycle Bin is available only on Windows; nothing was removed",
        ));
    }
    #[cfg(windows)]
    {
        super::ensure_recyclable(&validate_delete_target(path, allow_dangerous)?.metadata)?;
        preview_path(path, &FilterConfig::default(), allow_dangerous)
    }
}

/// --only-empty never removes a file, a directory link, or a non-empty directory.
pub fn preview_only_empty(path: &Path, allow_dangerous: bool) -> io::Result<TreeStats> {
    if crate::scan::stop_checkpoint() {
        return Err(crate::scan::interrupted());
    }
    let metadata = validate_delete_target(path, allow_dangerous)?.metadata;
    if is_reparse_or_symlink(&metadata)
        || !metadata.is_dir()
        || std::fs::read_dir(path)?.next().transpose()?.is_some()
    {
        Ok(TreeStats::default())
    } else {
        Ok(TreeStats::dir())
    }
}

#[cfg(windows)]
fn scan_dir_resilient(
    root: &Path,
    filter: &FilterConfig,
    fail_on_root_open: bool,
    report: &mut PreviewReport,
) -> io::Result<()> {
    struct Frame {
        path: PathBuf,
        dir: crate::winapi::DirHandle,
        listing: crate::winapi::DirListing,
        removable: bool,
        populated: bool,
    }

    enum StepOutcome {
        Done,
        Continue,
        Push(Frame),
    }

    if crate::scan::stop_checkpoint() {
        return Err(crate::scan::interrupted());
    }
    let root_handle = match crate::winapi::DirHandle::open(root) {
        Ok(dir) => dir,
        Err(err) if fail_on_root_open => return Err(err),
        Err(err) => {
            report.record_inaccessible(root.to_path_buf(), &err);
            return Ok(());
        }
    };
    let mut stack = vec![Frame {
        path: root.to_path_buf(),
        dir: root_handle,
        listing: crate::winapi::DirListing::default(),
        removable: true,
        populated: false,
    }];
    let has_filter = !filter.is_empty();

    loop {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        let depth = stack.len();
        let outcome = {
            let current = stack.last_mut().expect("at least the root until return");
            let next_raw = match current.listing.next(&current.dir) {
                Ok(raw) => raw,
                Err(err) => {
                    current.removable = false;
                    let failed_path = current.path.clone();
                    report.record_inaccessible(failed_path, &err);
                    None
                }
            };
            match next_raw {
                None => StepOutcome::Done,
                Some(raw) => {
                    let child_path = crate::winapi::join_wide(&current.path, raw.name);
                    let skip = has_filter && filter.excludes_path(&child_path, root);
                    let is_link = raw.is_reparse_point();
                    let raw_is_dir = raw.is_dir();
                    let is_dir = !is_link && raw_is_dir;
                    let size = raw.size;

                    if is_dir && !skip {
                        if depth >= crate::scan::DEPTH_LIMIT {
                            current.removable = false;
                            report.record_inaccessible(child_path, &crate::scan::depth_limit());
                            StepOutcome::Continue
                        } else {
                            match current.dir.open_child(raw.name) {
                                Ok(child_handle) => {
                                    current.populated = true;
                                    let selected = !has_filter
                                        || filter.matches_relative(
                                            &child_path,
                                            root,
                                            false,
                                            Some(size),
                                            raw.modified_time(),
                                        );
                                    StepOutcome::Push(Frame {
                                        path: child_path,
                                        dir: child_handle,
                                        listing: crate::winapi::DirListing::default(),
                                        removable: selected,
                                        populated: false,
                                    })
                                }
                                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                                    StepOutcome::Continue
                                }
                                Err(err) => {
                                    current.removable = false;
                                    report.record_inaccessible(child_path, &err);
                                    StepOutcome::Continue
                                }
                            }
                        }
                    } else {
                        current.populated = true;
                        if skip {
                            current.removable = false;
                            StepOutcome::Continue
                        } else {
                            let sizeless = filter.has_size_filter() && is_link;
                            let selected = !has_filter
                                || (!sizeless
                                    && filter.matches_relative(
                                        &child_path,
                                        root,
                                        !is_link && !is_dir,
                                        Some(size),
                                        raw.modified_time(),
                                    ));
                            if selected {
                                if is_link {
                                    report.stats += TreeStats::link();
                                } else {
                                    report.stats += TreeStats::file(size);
                                }
                            } else {
                                current.removable = false;
                            }
                            StepOutcome::Continue
                        }
                    }
                }
            }
        };

        match outcome {
            StepOutcome::Continue => {}
            StepOutcome::Push(frame) => stack.push(frame),
            StepOutcome::Done => {
                let mut finished = stack.pop().expect("current frame exists");
                finished.removable &= finished.populated || !filter.has_size_filter();
                if finished.removable {
                    report.stats += TreeStats::dir();
                }
                let Some(parent) = stack.last_mut() else {
                    return Ok(());
                };
                if !finished.removable {
                    parent.removable = false;
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn scan_dir_resilient(
    root: &Path,
    filter: &FilterConfig,
    fail_on_root_open: bool,
    report: &mut PreviewReport,
) -> io::Result<()> {
    struct Frame {
        path: PathBuf,
        stream: std::fs::ReadDir,
        removable: bool,
        populated: bool,
    }

    enum StepOutcome {
        Done,
        Continue,
        Push(Frame),
    }

    if crate::scan::stop_checkpoint() {
        return Err(crate::scan::interrupted());
    }
    let root_stream = match std::fs::read_dir(root) {
        Ok(stream) => stream,
        Err(err) if fail_on_root_open => return Err(err),
        Err(err) => {
            report.record_inaccessible(root.to_path_buf(), &err);
            return Ok(());
        }
    };
    let mut stack = vec![Frame {
        path: root.to_path_buf(),
        stream: root_stream,
        removable: true,
        populated: false,
    }];
    let has_filter = !filter.is_empty();

    loop {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        let depth = stack.len();
        let outcome = {
            let current = stack.last_mut().expect("at least the root until return");
            match current.stream.next() {
                None => StepOutcome::Done,
                Some(Err(err)) => {
                    current.removable = false;
                    let failed_path = current.path.clone();
                    report.record_inaccessible(failed_path, &err);
                    StepOutcome::Continue
                }
                Some(Ok(entry)) => {
                    let child_path = entry.path();
                    match std::fs::symlink_metadata(&child_path) {
                        Err(err) if err.kind() == io::ErrorKind::NotFound => StepOutcome::Continue,
                        Err(err) => {
                            current.removable = false;
                            report.record_inaccessible(child_path, &err);
                            StepOutcome::Continue
                        }
                        Ok(meta) => {
                            let skip = has_filter && filter.excludes_path(&child_path, root);
                            let is_link = meta.file_type().is_symlink();
                            let is_dir = !is_link && meta.is_dir();
                            let size = if !is_link && meta.is_file() {
                                meta.len()
                            } else {
                                0
                            };
                            let modified_time = meta.modified().ok();

                            if is_dir && !skip {
                                if depth >= crate::scan::DEPTH_LIMIT {
                                    current.removable = false;
                                    report.record_inaccessible(
                                        child_path,
                                        &crate::scan::depth_limit(),
                                    );
                                    StepOutcome::Continue
                                } else {
                                    match std::fs::read_dir(&child_path) {
                                        Ok(stream) => {
                                            current.populated = true;
                                            let selected = !has_filter
                                                || filter.matches_relative(
                                                    &child_path,
                                                    root,
                                                    false,
                                                    Some(size),
                                                    modified_time,
                                                );
                                            StepOutcome::Push(Frame {
                                                path: child_path,
                                                stream,
                                                removable: selected,
                                                populated: false,
                                            })
                                        }
                                        Err(err) if err.kind() == io::ErrorKind::NotFound => {
                                            StepOutcome::Continue
                                        }
                                        Err(err) => {
                                            current.removable = false;
                                            report.record_inaccessible(child_path, &err);
                                            StepOutcome::Continue
                                        }
                                    }
                                }
                            } else {
                                current.populated = true;
                                if skip {
                                    current.removable = false;
                                } else {
                                    let sizeless = filter.has_size_filter() && is_link;
                                    let selected = !has_filter
                                        || (!sizeless
                                            && filter.matches_relative(
                                                &child_path,
                                                root,
                                                !is_link && !is_dir,
                                                Some(size),
                                                modified_time,
                                            ));
                                    if selected {
                                        if is_link {
                                            report.stats += TreeStats::link();
                                        } else {
                                            report.stats += TreeStats::file(size);
                                        }
                                    } else {
                                        current.removable = false;
                                    }
                                }
                                StepOutcome::Continue
                            }
                        }
                    }
                }
            }
        };

        match outcome {
            StepOutcome::Continue => {}
            StepOutcome::Push(frame) => stack.push(frame),
            StepOutcome::Done => {
                let mut finished = stack.pop().expect("current frame exists");
                finished.removable &= finished.populated || !filter.has_size_filter();
                if finished.removable {
                    report.stats += TreeStats::dir();
                }
                let Some(parent) = stack.last_mut() else {
                    return Ok(());
                };
                if !finished.removable {
                    parent.removable = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static PREVIEW_TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = PREVIEW_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("zap-preview-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct CleanupDir {
        root: PathBuf,
        locked: Option<PathBuf>,
    }

    impl Drop for CleanupDir {
        fn drop(&mut self) {
            if let Some(ref locked) = self.locked {
                #[cfg(windows)]
                {
                    let _ = std::process::Command::new("icacls")
                        .arg(locked)
                        .args(["/remove:d", "*S-1-1-0"])
                        .output();
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(locked, fs::Permissions::from_mode(0o700));
                }
            }
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn preview_continues_past_inaccessible_subdir() {
        let root = temp_dir("inaccessible");
        let good_a = root.join("a_good");
        let locked = root.join("b_locked");
        let good_c = root.join("c_good");
        fs::create_dir_all(&good_a).unwrap();
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(&good_c).unwrap();
        fs::write(good_a.join("one.bin"), vec![1u8; 10]).unwrap();
        fs::write(locked.join("secret.bin"), vec![2u8; 20]).unwrap();
        fs::write(good_c.join("two.bin"), vec![3u8; 30]).unwrap();

        let _cleanup = CleanupDir {
            root: root.clone(),
            locked: Some(locked.clone()),
        };

        #[cfg(windows)]
        {
            let output = std::process::Command::new("icacls")
                .arg(&locked)
                .args(["/deny", "*S-1-1-0:(R)"])
                .output()
                .expect("icacls should be available on Windows");
            if !output.status.success() {
                return;
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            // Skip when running as root (CAP_DAC_OVERRIDE ignores chmod 000).
            if fs::read_dir(&locked).is_ok() {
                return;
            }
        }

        let report = preview_path_detailed(
            &root,
            &FilterConfig::default(),
            PreviewMode::Permanent,
            false,
        )
        .unwrap();

        assert_eq!(
            report.stats.files, 2,
            "both accessible sibling files counted"
        );
        assert_eq!(report.stats.bytes, 40, "10 + 30 accessible bytes counted");
        assert_eq!(
            report.stats.dirs, 2,
            "a_good and c_good are removable; root and b_locked are not"
        );
        assert_eq!(report.inaccessible_paths, vec![locked.clone()]);
        assert_eq!(report.preview_errors.len(), 1);
        assert_eq!(report.preview_errors[0].path, locked);
        assert!(!report.would_refuse);
        assert!(report.refused_paths.is_empty());
        assert!(!report.is_complete());

        // Legacy preview_path must also continue scanning past the locked subdir.
        let legacy_stats = preview_path(&root, &FilterConfig::default(), false).unwrap();
        assert_eq!(legacy_stats, report.stats);
    }

    #[test]
    fn preview_reports_refused_paths_and_continues_batch() {
        let root = temp_dir("refusals");
        let ok_file = root.join("deletable.txt");
        fs::write(&ok_file, b"hello").unwrap();
        let _cleanup = CleanupDir {
            root: root.clone(),
            locked: None,
        };

        #[cfg(windows)]
        let targets = vec![
            ok_file.clone(),
            PathBuf::from(r"C:\"),
            PathBuf::from(r"C:\Windows"),
            PathBuf::from("C:"),
            root.join("trailing."),
        ];
        #[cfg(not(windows))]
        let targets = vec![ok_file.clone(), PathBuf::from("/")];

        let report = preview_paths(
            &targets,
            &FilterConfig::default(),
            PreviewMode::Permanent,
            false,
        )
        .unwrap();

        assert!(report.would_refuse);
        assert_eq!(report.stats, TreeStats::file(5));
        #[cfg(windows)]
        {
            assert_eq!(report.refused_paths.len(), 4);
            let refused: Vec<&Path> = report
                .refused_paths
                .iter()
                .map(|entry| entry.path.as_path())
                .collect();
            assert!(refused.contains(&Path::new(r"C:\")));
            assert!(refused.contains(&Path::new(r"C:\Windows")));
            assert!(refused.contains(&Path::new("C:")));
            assert!(refused.contains(&root.join("trailing.").as_path()));
            assert!(check_refusal(Path::new(r"C:\"), PreviewMode::Permanent, true).is_some());
            assert!(
                check_refusal(Path::new(r"C:\Windows"), PreviewMode::Permanent, false).is_some()
            );
            assert!(check_refusal(&ok_file, PreviewMode::Permanent, false).is_none());
        }
        #[cfg(not(windows))]
        {
            assert_eq!(report.refused_paths.len(), 1);
            assert_eq!(report.refused_paths[0].path, Path::new("/"));
            assert!(check_refusal(Path::new("/"), PreviewMode::Permanent, true).is_some());
            assert!(check_refusal(&ok_file, PreviewMode::Recycle, false).is_some());
        }
    }

    #[test]
    #[cfg(windows)]
    fn preview_recycle_reports_junction_as_refused() {
        let root = temp_dir("recycle-junction");
        let target = root.join("target");
        let link = root.join("junction");
        fs::create_dir(&target).unwrap();
        let _cleanup = CleanupDir {
            root: root.clone(),
            locked: None,
        };

        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(status.status.success());

        let report =
            preview_path_detailed(&link, &FilterConfig::default(), PreviewMode::Recycle, false)
                .unwrap();
        assert!(report.would_refuse);
        assert_eq!(report.refused_paths.len(), 1);
        assert_eq!(report.refused_paths[0].path, link);
        assert_eq!(report.stats, TreeStats::default());
        assert!(check_refusal(&link, PreviewMode::Recycle, false).is_some());
    }
}
