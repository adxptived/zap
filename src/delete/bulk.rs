use super::*;
use rayon::prelude::*;

#[derive(Debug, Default)]
pub struct BulkDeleteSummary {
    pub deleted: u64,
    pub errors: Vec<(std::path::PathBuf, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootKind {
    File,
    FileLink,
    DirLink,
}

#[derive(Clone, Debug)]
pub struct FileRoot {
    pub path: std::path::PathBuf,
    pub kind: RootKind,
    pub size: u64,
}

#[derive(Debug, Default)]
pub struct RootPartition {
    pub files: Vec<FileRoot>,
    pub dirs: Vec<std::path::PathBuf>,
    pub failed: Vec<(std::path::PathBuf, String)>,
}

/// Classify top-level roots in parallel (`GetFileAttributesExW` / `symlink_metadata` once per path).
/// Symlinks and Windows reparse points (including directory junctions) are
/// placed in `files` so they are unlinked, never traversed.
pub fn partition_roots(paths: &[std::path::PathBuf]) -> RootPartition {
    partition_roots_inner(paths, true)
}

/// Like [`partition_roots`], but skips querying file sizes on Windows
/// (`GetFileAttributesW` instead of `GetFileAttributesExW`) when callers
/// only delete and never display byte totals.
pub fn partition_roots_no_size(paths: &[std::path::PathBuf]) -> RootPartition {
    partition_roots_inner(paths, false)
}

fn partition_roots_inner(paths: &[std::path::PathBuf], need_size: bool) -> RootPartition {
    enum Classified {
        File(FileRoot),
        Dir(std::path::PathBuf),
        Failed(std::path::PathBuf, String),
    }

    let classify = |path: &std::path::PathBuf| {
        #[cfg(windows)]
        {
            let res = if need_size {
                crate::winapi::file_attributes_and_size(path)
            } else {
                crate::winapi::file_attributes(path).map(|attrs| (attrs, 0))
            };
            match res {
                Ok((attrs, size)) => {
                    let is_link = attrs & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0;
                    let is_dir_attr = attrs & crate::winapi::FILE_ATTRIBUTE_DIRECTORY != 0;
                    if is_link {
                        let kind = if is_dir_attr {
                            RootKind::DirLink
                        } else {
                            RootKind::FileLink
                        };
                        Classified::File(FileRoot {
                            path: path.clone(),
                            kind,
                            size,
                        })
                    } else if is_dir_attr {
                        Classified::Dir(path.clone())
                    } else {
                        Classified::File(FileRoot {
                            path: path.clone(),
                            kind: RootKind::File,
                            size,
                        })
                    }
                }
                Err(err) => Classified::Failed(path.clone(), err.to_string()),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = need_size;
            match std::fs::symlink_metadata(path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        Classified::File(FileRoot {
                            path: path.clone(),
                            kind: RootKind::FileLink,
                            size: meta.len(),
                        })
                    } else if meta.is_dir() {
                        Classified::Dir(path.clone())
                    } else {
                        Classified::File(FileRoot {
                            path: path.clone(),
                            kind: RootKind::File,
                            size: meta.len(),
                        })
                    }
                }
                Err(err) => Classified::Failed(path.clone(), err.to_string()),
            }
        }
    };

    // Avoid waking or initializing a Rayon pool for small batches.
    let items: Vec<Classified> = if paths.len() < 64 {
        paths.iter().map(classify).collect()
    } else {
        paths.par_iter().map(classify).collect()
    };

    let mut out = RootPartition::default();
    for item in items {
        match item {
            Classified::File(f) => out.files.push(f),
            Classified::Dir(d) => out.dirs.push(d),
            Classified::Failed(p, e) => out.failed.push((p, e)),
        }
    }
    out
}

/// Delete many already-selected top-level files/symlinks with one Rayon pass.
///
/// This avoids spawning one task/progress bar per file when Explorer or the CLI
/// passes thousands of individual files. Callers still perform path-level
/// validation before choosing this fast path.
pub fn delete_file_roots_bulk(
    paths: &[std::path::PathBuf],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
) -> BulkDeleteSummary {
    delete_file_roots_bulk_with_impact(
        paths,
        shred,
        allow_dangerous,
        bar,
        crate::parallelism::Impact::Balanced,
    )
}

pub fn delete_file_roots_bulk_with_impact(
    paths: &[std::path::PathBuf],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> BulkDeleteSummary {
    let partition = partition_roots(paths);
    let mut summary =
        delete_partitioned_files_bulk(&partition.files, shred, allow_dangerous, bar, impact);
    summary.errors.extend(partition.failed);
    for dir in partition.dirs {
        summary.errors.push((
            dir.clone(),
            format!(
                "bulk deletion only accepts files or symlinks: {}",
                dir.display()
            ),
        ));
    }
    summary
}

pub fn delete_partitioned_files_bulk(
    files: &[FileRoot],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> BulkDeleteSummary {
    delete_partitioned_files_bulk_with_progress(files, shred, allow_dangerous, bar, impact, None)
}

pub fn delete_partitioned_files_bulk_with_progress(
    files: &[FileRoot],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> BulkDeleteSummary {
    delete_partitioned_files_bulk_with_shred_passes(
        files,
        shred,
        crate::shred::DEFAULT_SHRED_PASSES,
        allow_dangerous,
        bar,
        impact,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn delete_partitioned_files_bulk_with_shred_passes(
    files: &[FileRoot],
    shred: bool,
    shred_passes: usize,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> BulkDeleteSummary {
    let shred_passes = crate::shred::clamp_shred_passes(shred_passes);
    #[cfg(windows)]
    {
        delete_partitioned_files_windows(
            files,
            shred,
            shred_passes,
            allow_dangerous,
            bar,
            impact,
            progress,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = progress;
        let paths: Vec<std::path::PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        delete_paths_legacy(&paths, shred, shred_passes, allow_dangerous, bar, impact)
    }
}

#[cfg(windows)]
fn normalize_parent(path: &Path) -> Option<&Path> {
    path.parent().map(|p| {
        if p.as_os_str().is_empty() {
            Path::new(".")
        } else {
            p
        }
    })
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn delete_partitioned_files_windows(
    files: &[FileRoot],
    shred: bool,
    shred_passes: usize,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> BulkDeleteSummary {
    use std::collections::HashMap;

    let deleted = AtomicU64::new(0);
    let processed = AtomicU64::new(0);
    let errors = Mutex::new(Vec::<(std::path::PathBuf, String)>::new());
    let remover = crate::tree_delete::EntryRemover::with_shred_passes(impact, shred, shred_passes);

    let mark_cancelled = |skipped: &[&FileRoot]| {
        if skipped.is_empty() {
            return;
        }
        if let Ok(mut guard) = errors.lock() {
            for item in skipped {
                guard.push((item.path.clone(), "cancelled by user".to_owned()));
            }
        }
        let p = processed.fetch_add(skipped.len() as u64, Ordering::Relaxed) + skipped.len() as u64;
        if let Some(b) = bar {
            b.set_position(p);
        }
        if let Some(callback) = progress {
            callback(p);
        }
    };

    let mut group_map: HashMap<Option<&Path>, Vec<&FileRoot>> = HashMap::new();
    for file in files {
        group_map
            .entry(normalize_parent(&file.path))
            .or_default()
            .push(file);
    }
    let groups: Vec<(Option<&Path>, Vec<&FileRoot>)> = group_map.into_iter().collect();
    let parallel_groups = groups.len() >= 2 && (files.len() >= 32 || shred);

    let process_group = |(parent_opt, group): (Option<&Path>, Vec<&FileRoot>)| {
        if crate::stop::is_stop_requested() {
            mark_cancelled(&group);
            return;
        }
        let opened = parent_opt.and_then(|parent| {
            let canonical_parent =
                crate::protect::validate_parent_dir(parent, allow_dangerous).ok()?;
            // Open the same canonical identity that passed protection checks;
            // reopening the original spelling leaves a junction-swap window.
            let dir_handle = crate::winapi::DirHandle::open(&canonical_parent).ok()?;
            Some((canonical_parent, dir_handle))
        });

        let Some((canonical_parent, dir_handle)) = opened else {
            let fallback_paths: Vec<std::path::PathBuf> =
                group.iter().map(|f| f.path.clone()).collect();
            let sub = delete_paths_legacy(
                &fallback_paths,
                shred,
                shred_passes,
                allow_dangerous,
                None,
                impact,
            );
            deleted.fetch_add(sub.deleted, Ordering::Relaxed);
            if let Ok(mut guard) = errors.lock() {
                guard.extend(sub.errors);
            }
            let p = processed.fetch_add(group.len() as u64, Ordering::Relaxed) + group.len() as u64;
            if let Some(b) = bar {
                b.set_position(p);
            }
            if let Some(callback) = progress {
                callback(p);
            }
            return;
        };

        let skip_child_check =
            allow_dangerous || crate::protect::children_cannot_be_protected(&canonical_parent);

        let delete_one = |item: &FileRoot| -> io::Result<()> {
            #[cfg(test)]
            if crate::delete::is_injected_failure(&item.path) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected remove_file failure",
                ));
            }
            let Some(name) = item.path.file_name() else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("path has no file name: {}", item.path.display()),
                ));
            };
            let is_link = item.kind != RootKind::File;
            let is_dir = item.kind == RootKind::DirLink;
            if !is_link && !skip_child_check {
                crate::protect::check_child(&canonical_parent, name, allow_dangerous)?;
            }
            crate::winapi::with_wide_stack(name, false, |name_w| {
                remover.remove(&dir_handle, name_w, is_dir, is_link)
            })
        };

        if group.len() < 64 {
            let mut local_deleted = 0u64;
            let mut local_processed = 0u64;
            for (i, item) in group.iter().enumerate() {
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    if local_deleted > 0 {
                        deleted.fetch_add(local_deleted, Ordering::Relaxed);
                        local_deleted = 0;
                    }
                    if local_processed > 0 {
                        processed.fetch_add(local_processed, Ordering::Relaxed);
                        local_processed = 0;
                    }
                    mark_cancelled(&group[i..]);
                    break;
                }
                match delete_one(item) {
                    Ok(()) => {
                        local_deleted += 1;
                    }
                    Err(err) => {
                        if let Ok(mut guard) = errors.lock() {
                            guard.push((item.path.clone(), err.to_string()));
                        }
                    }
                }
                local_processed += 1;
                if !parallel_groups || shred || local_processed.is_multiple_of(16) {
                    if local_deleted > 0 {
                        deleted.fetch_add(local_deleted, Ordering::Relaxed);
                        local_deleted = 0;
                    }
                    let p =
                        processed.fetch_add(local_processed, Ordering::Relaxed) + local_processed;
                    local_processed = 0;
                    if let Some(callback) = progress {
                        callback(p);
                    }
                    if let Some(b) = bar {
                        if shred || p.is_multiple_of(16) {
                            b.set_position(p);
                        }
                    }
                }
            }
            if local_deleted > 0 {
                deleted.fetch_add(local_deleted, Ordering::Relaxed);
            }
            if local_processed > 0 {
                let p = processed.fetch_add(local_processed, Ordering::Relaxed) + local_processed;
                if let Some(callback) = progress {
                    callback(p);
                }
            }
            if let Some(b) = bar {
                b.set_position(processed.load(Ordering::Relaxed));
            }
            if parallel_groups {
                crate::parallelism::yield_between_batches(impact);
            }
            return;
        }

        let threads = rayon::current_num_threads().max(1);
        let cs = (group.len() / threads).clamp(16, impact.batch_size());
        group.par_chunks(cs).for_each(|chunk| {
            if crate::stop::is_stop_requested() {
                mark_cancelled(chunk);
                return;
            }
            let mut local_deleted = 0u64;
            let mut local_processed = 0u64;
            for (i, item) in chunk.iter().enumerate() {
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    if local_deleted > 0 {
                        deleted.fetch_add(local_deleted, Ordering::Relaxed);
                        local_deleted = 0;
                    }
                    if local_processed > 0 {
                        processed.fetch_add(local_processed, Ordering::Relaxed);
                        local_processed = 0;
                    }
                    mark_cancelled(&chunk[i..]);
                    break;
                }
                match delete_one(item) {
                    Ok(()) => {
                        local_deleted += 1;
                    }
                    Err(err) => {
                        if let Ok(mut guard) = errors.lock() {
                            guard.push((item.path.clone(), err.to_string()));
                        }
                    }
                }
                local_processed += 1;
                if local_processed.is_multiple_of(64) {
                    if local_deleted > 0 {
                        deleted.fetch_add(local_deleted, Ordering::Relaxed);
                        local_deleted = 0;
                    }
                    let p =
                        processed.fetch_add(local_processed, Ordering::Relaxed) + local_processed;
                    local_processed = 0;
                    if let Some(callback) = progress {
                        callback(p);
                    }
                }
            }
            if local_deleted > 0 {
                deleted.fetch_add(local_deleted, Ordering::Relaxed);
            }
            if local_processed > 0 {
                processed.fetch_add(local_processed, Ordering::Relaxed);
            }
            let p = processed.load(Ordering::Relaxed);
            if let Some(b) = bar {
                b.set_position(p);
            }
            if let Some(callback) = progress {
                callback(p);
            }
            crate::parallelism::yield_between_batches(impact);
        });
    };

    if parallel_groups {
        groups.into_par_iter().for_each(process_group);
    } else {
        groups.into_iter().for_each(process_group);
    }

    BulkDeleteSummary {
        deleted: deleted.load(Ordering::Relaxed),
        errors: errors.into_inner().unwrap_or_default(),
    }
}

/// Delete multiple top-level directories in bulk, sharing parent handle
/// validation and progress while isolating failures per selected root.
pub fn delete_partitioned_dirs_bulk(
    dirs: &[std::path::PathBuf],
    shred: bool,
    allow_dangerous: bool,
    impact: crate::parallelism::Impact,
) -> Vec<(std::path::PathBuf, io::Error)> {
    delete_partitioned_dirs_bulk_with_progress(dirs, shred, allow_dangerous, impact, None)
}

pub fn delete_partitioned_dirs_bulk_with_progress(
    dirs: &[std::path::PathBuf],
    shred: bool,
    allow_dangerous: bool,
    impact: crate::parallelism::Impact,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> Vec<(std::path::PathBuf, io::Error)> {
    delete_partitioned_dirs_bulk_with_shred_passes(
        dirs,
        shred,
        crate::shred::DEFAULT_SHRED_PASSES,
        allow_dangerous,
        impact,
        progress,
    )
}

pub fn delete_partitioned_dirs_bulk_with_shred_passes(
    dirs: &[std::path::PathBuf],
    shred: bool,
    shred_passes: usize,
    allow_dangerous: bool,
    impact: crate::parallelism::Impact,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> Vec<(std::path::PathBuf, io::Error)> {
    let shred_passes = crate::shred::clamp_shred_passes(shred_passes);
    #[cfg(windows)]
    {
        delete_partitioned_dirs_windows(
            dirs,
            shred,
            shred_passes,
            allow_dangerous,
            impact,
            progress,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = progress;
        let opts_template = |allow: bool| {
            let mut o = DeleteOptions::default().with_impact(impact).silent();
            if shred {
                o = o.shred().with_shred_passes(shred_passes);
            }
            if allow {
                o = o.allow_dangerous();
            }
            o
        };
        dirs.par_iter()
            .filter_map(|dir| {
                if crate::stop::is_stop_requested() {
                    return Some((
                        dir.clone(),
                        io::Error::new(io::ErrorKind::Interrupted, "cancelled by user"),
                    ));
                }
                crate::delete::delete_path(dir, opts_template(allow_dangerous))
                    .err()
                    .map(|err| (dir.clone(), err))
            })
            .collect()
    }
}

/// One sink for each selected directory, including directories discovered in a
/// mixed selection. Sharing the sink by parent would associate failures with
/// the wrong sibling under Rayon. Only the progress counter is shared.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn delete_dir_root(
    parent: &crate::winapi::DirHandle,
    path: &Path,
    name: &[u16],
    shred: bool,
    shred_passes: usize,
    impact: crate::parallelism::Impact,
    removed: &AtomicU64,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> io::Result<()> {
    let failures = Mutex::new(super::report::FailureReport::default());
    let deleter = crate::tree_delete::TreeDeleter::new(shred, impact, &failures, removed, progress)
        .with_shred_passes(shred_passes);
    let result = deleter.delete_child_dir(parent, path, name);
    let report = super::report::lock_failures(&failures);
    report.root_result(result)
}

#[cfg(windows)]
fn delete_partitioned_dirs_windows(
    dirs: &[std::path::PathBuf],
    shred: bool,
    shred_passes: usize,
    allow_dangerous: bool,
    impact: crate::parallelism::Impact,
    progress: Option<&(dyn Fn(u64) + Sync)>,
) -> Vec<(std::path::PathBuf, io::Error)> {
    use std::collections::HashMap;

    let errors = Mutex::new(Vec::<(std::path::PathBuf, io::Error)>::new());
    let removed = AtomicU64::new(0);
    let mut group_map: HashMap<Option<&Path>, Vec<&std::path::PathBuf>> = HashMap::new();
    for dir in dirs {
        group_map
            .entry(normalize_parent(dir))
            .or_default()
            .push(dir);
    }
    let groups: Vec<(Option<&Path>, Vec<&std::path::PathBuf>)> = group_map.into_iter().collect();

    let fallback_one = |dir: &Path| -> Option<(std::path::PathBuf, io::Error)> {
        let mut opts = DeleteOptions::default().with_impact(impact).silent();
        if shred {
            opts = opts.shred().with_shred_passes(shred_passes);
        }
        if allow_dangerous {
            opts = opts.allow_dangerous();
        }
        crate::delete::delete_path(dir, opts)
            .err()
            .map(|err| (dir.to_path_buf(), err))
    };

    let process_group = |(parent_opt, group): (Option<&Path>, Vec<&std::path::PathBuf>)| {
        if crate::stop::is_stop_requested() {
            if let Ok(mut guard) = errors.lock() {
                for dir in group {
                    guard.push((
                        dir.clone(),
                        io::Error::new(io::ErrorKind::Interrupted, "cancelled by user"),
                    ));
                }
            }
            return;
        }
        let opened = parent_opt.and_then(|parent| {
            let canonical_parent =
                crate::protect::validate_parent_dir(parent, allow_dangerous).ok()?;
            // Open the same canonical identity that passed protection checks;
            // reopening the original spelling leaves a junction-swap window.
            let dir_handle = crate::winapi::DirHandle::open(&canonical_parent).ok()?;
            Some((canonical_parent, dir_handle))
        });

        let Some((canonical_parent, dir_handle)) = opened else {
            let sub_errors: Vec<_> = if group.len() >= 2 {
                group.par_iter().filter_map(|d| fallback_one(d)).collect()
            } else {
                group.iter().filter_map(|d| fallback_one(d)).collect()
            };
            if let Ok(mut guard) = errors.lock() {
                guard.extend(sub_errors);
            }
            return;
        };

        let skip_child_check =
            allow_dangerous || crate::protect::children_cannot_be_protected(&canonical_parent);

        let delete_one_dir = |dir: &std::path::PathBuf| {
            let Some(name) = dir.file_name() else {
                if let Ok(mut guard) = errors.lock() {
                    guard.push((
                        dir.clone(),
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("path has no file name: {}", dir.display()),
                        ),
                    ));
                }
                return;
            };
            if !skip_child_check {
                if let Err(err) =
                    crate::protect::check_child(&canonical_parent, name, allow_dangerous)
                {
                    if let Ok(mut guard) = errors.lock() {
                        guard.push((dir.clone(), err));
                    }
                    return;
                }
            }
            let res = crate::winapi::with_wide_stack(name, false, |name_w| {
                delete_dir_root(
                    &dir_handle,
                    dir,
                    name_w,
                    shred,
                    shred_passes,
                    impact,
                    &removed,
                    progress,
                )
            });
            if let Err(err) = res {
                if let Ok(mut guard) = errors.lock() {
                    guard.push((dir.clone(), err));
                }
            }
        };

        if group.len() >= 2 {
            group.par_iter().for_each(|dir| delete_one_dir(dir));
        } else {
            for dir in group {
                delete_one_dir(dir);
            }
        }
    };

    if groups.len() >= 2 {
        groups.into_par_iter().for_each(process_group);
    } else {
        groups.into_iter().for_each(process_group);
    }

    if let Some(cb) = progress {
        cb(removed.load(Ordering::Relaxed));
    }

    errors.into_inner().unwrap_or_default()
}

/// Delete mixed top-level paths directly via parent `DirHandle`s on Windows
/// without a separate `GetFileAttributesW` classification pass when the parent
/// directory is provably outside any protected prefix.
pub fn delete_roots_bulk(
    paths: &[std::path::PathBuf],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> Vec<(std::path::PathBuf, io::Error)> {
    #[cfg(windows)]
    if !shred {
        return delete_roots_bulk_windows(paths, allow_dangerous, bar, impact);
    }
    delete_roots_bulk_fallback(paths, shred, allow_dangerous, bar, impact)
}

fn delete_roots_bulk_fallback(
    paths: &[std::path::PathBuf],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> Vec<(std::path::PathBuf, io::Error)> {
    let partition = partition_roots_no_size(paths);
    let mut errors = Vec::new();
    if !partition.files.is_empty() {
        let summary =
            delete_partitioned_files_bulk(&partition.files, shred, allow_dangerous, bar, impact);
        for (path, msg) in summary.errors {
            let err = if msg == "cancelled by user" {
                io::Error::new(io::ErrorKind::Interrupted, msg)
            } else {
                io::Error::other(msg)
            };
            errors.push((path, err));
        }
    }
    for (path, msg) in partition.failed {
        errors.push((path, io::Error::other(msg)));
    }
    if !partition.dirs.is_empty() {
        errors.extend(delete_partitioned_dirs_bulk(
            &partition.dirs,
            shred,
            allow_dangerous,
            impact,
        ));
    }
    errors
}

#[cfg(windows)]
fn delete_roots_bulk_windows(
    paths: &[std::path::PathBuf],
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> Vec<(std::path::PathBuf, io::Error)> {
    use std::collections::HashMap;

    let processed = AtomicU64::new(0);
    let errors = Mutex::new(Vec::<(std::path::PathBuf, io::Error)>::new());
    let mut group_map: HashMap<Option<&Path>, Vec<&std::path::PathBuf>> = HashMap::new();
    for path in paths {
        group_map
            .entry(normalize_parent(path))
            .or_default()
            .push(path);
    }
    let groups: Vec<(Option<&Path>, Vec<&std::path::PathBuf>)> = group_map.into_iter().collect();
    let parallel_groups = groups.len() >= 2 && paths.len() >= 32;

    let push_cancelled = |skipped: &[&std::path::PathBuf]| {
        if let Ok(mut guard) = errors.lock() {
            for p in skipped {
                guard.push((
                    (*p).clone(),
                    io::Error::new(io::ErrorKind::Interrupted, "cancelled by user"),
                ));
            }
        }
    };

    let process_group = |(parent_opt, group): (Option<&Path>, Vec<&std::path::PathBuf>)| {
        if crate::stop::is_stop_requested() {
            push_cancelled(&group);
            return;
        }
        let opened = parent_opt.and_then(|parent| {
            let canonical_parent =
                crate::protect::validate_parent_dir(parent, allow_dangerous).ok()?;
            let skip_child_check =
                allow_dangerous || crate::protect::children_cannot_be_protected(&canonical_parent);
            if !skip_child_check {
                return None;
            }
            // Open the same canonical identity that passed protection checks;
            // reopening the original spelling leaves a junction-swap window.
            let dir_handle = crate::winapi::DirHandle::open(&canonical_parent).ok()?;
            Some(dir_handle)
        });

        let Some(dir_handle) = opened else {
            let fallback_paths: Vec<std::path::PathBuf> =
                group.iter().map(|p| (*p).clone()).collect();
            let sub =
                delete_roots_bulk_fallback(&fallback_paths, false, allow_dangerous, None, impact);
            if let Ok(mut guard) = errors.lock() {
                guard.extend(sub);
            }
            let p = processed.fetch_add(group.len() as u64, Ordering::Relaxed) + group.len() as u64;
            if let Some(b) = bar {
                b.set_position(p);
            }
            return;
        };

        let remover = crate::tree_delete::EntryRemover::new(impact, false);
        let removed = AtomicU64::new(0);

        // Non-empty directories are collected here and emptied together below,
        // so several large roots share the pool instead of running in turn.
        let trees = Mutex::new(Vec::<&std::path::PathBuf>::new());
        let defer = |path| {
            trees
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(path)
        };
        // `false`: a directory with content, left for the second pass.
        let delete_one = |path: &std::path::PathBuf| -> io::Result<bool> {
            let Some(name) = path.file_name() else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("path has no file name: {}", path.display()),
                ));
            };
            crate::winapi::with_wide_stack(name, false, |name_w| {
                match remover.unlink_any(&dir_handle, name_w) {
                    Ok(()) => Ok(true),
                    Err(err) if err.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(false),
                    Err(err) => Err(err),
                }
            })
        };

        if group.len() < 64 {
            for (i, path) in group.iter().enumerate() {
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    push_cancelled(&group[i..]);
                    break;
                }
                match delete_one(path) {
                    Ok(true) => {}
                    Ok(false) => {
                        defer(*path);
                        continue;
                    }
                    Err(err) => {
                        if let Ok(mut guard) = errors.lock() {
                            guard.push(((*path).clone(), err));
                        }
                    }
                }
                let p = processed.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(b) = bar {
                    if p.is_multiple_of(16) {
                        b.set_position(p);
                    }
                }
            }
            if let Some(b) = bar {
                b.set_position(processed.load(Ordering::Relaxed));
            }
        } else {
            let threads = rayon::current_num_threads().max(1);
            let cs = (group.len() / threads).clamp(16, impact.batch_size());
            group.par_chunks(cs).for_each(|chunk| {
                if crate::stop::is_stop_requested() {
                    push_cancelled(chunk);
                    return;
                }
                for (i, path) in chunk.iter().enumerate() {
                    crate::stop::wait_if_paused();
                    if crate::stop::is_stop_requested() {
                        push_cancelled(&chunk[i..]);
                        break;
                    }
                    match delete_one(path) {
                        Ok(true) => {}
                        Ok(false) => {
                            defer(*path);
                            continue;
                        }
                        Err(err) => {
                            if let Ok(mut guard) = errors.lock() {
                                guard.push(((*path).clone(), err));
                            }
                        }
                    }
                    processed.fetch_add(1, Ordering::Relaxed);
                }
                if let Some(b) = bar {
                    b.set_position(processed.load(Ordering::Relaxed));
                }
                crate::parallelism::yield_between_batches(impact);
            });
        }

        let trees = trees
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        trees.par_iter().with_max_len(1).for_each(|path| {
            crate::stop::wait_if_paused();
            if crate::stop::is_stop_requested() {
                push_cancelled(std::slice::from_ref(path));
                return;
            }
            let name = path.file_name().unwrap_or_default();
            let result = crate::winapi::with_wide_stack(name, false, |name_w| {
                delete_dir_root(
                    &dir_handle,
                    path,
                    name_w,
                    false,
                    crate::shred::DEFAULT_SHRED_PASSES,
                    impact,
                    &removed,
                    None,
                )
            });
            if let Err(err) = result {
                if let Ok(mut guard) = errors.lock() {
                    guard.push(((*path).clone(), err));
                }
            }
            let p = processed.fetch_add(1, Ordering::Relaxed) + 1;
            if let Some(b) = bar {
                b.set_position(p);
            }
        });
    };

    if parallel_groups {
        groups.into_par_iter().for_each(process_group);
    } else {
        groups.into_iter().for_each(process_group);
    }

    errors.into_inner().unwrap_or_default()
}

fn delete_paths_legacy(
    paths: &[std::path::PathBuf],
    shred: bool,
    shred_passes: usize,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> BulkDeleteSummary {
    let deleted = AtomicU64::new(0);
    let processed = AtomicU64::new(0);
    let errors = Mutex::new(Vec::<(std::path::PathBuf, String)>::new());
    let cs = impact.batch_size();
    let shred_passes = crate::shred::clamp_shred_passes(shred_passes);

    let mark_cancelled = |skipped: &[std::path::PathBuf]| {
        if let Ok(mut guard) = errors.lock() {
            for path in skipped {
                guard.push((path.clone(), "cancelled by user".to_owned()));
            }
        }
    };

    let process_chunk = |chunk: &[std::path::PathBuf]| {
        if crate::stop::is_stop_requested() {
            mark_cancelled(chunk);
            return;
        }
        for (i, path) in chunk.iter().enumerate() {
            crate::stop::wait_if_paused();
            if crate::stop::is_stop_requested() {
                mark_cancelled(&chunk[i..]);
                break;
            }
            let result = validate_delete_target(path, allow_dangerous).and_then(|target| {
                if target.metadata.file_type().is_symlink() {
                    delete_symlink_for(path, impact)
                } else if !target.metadata.is_file() {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "bulk deletion only accepts files or symlinks: {}",
                            path.display()
                        ),
                    ))
                } else if shred {
                    crate::shred::shred_file(path, shred_passes)
                } else {
                    remove_file_with_retry_impact(path, impact)
                }
            });
            match result {
                Ok(()) => {
                    deleted.fetch_add(1, Ordering::Relaxed);
                }
                Err(err) => {
                    if let Ok(mut guard) = errors.lock() {
                        guard.push((path.clone(), err.to_string()));
                    }
                }
            }
            processed.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(b) = bar {
            b.set_position(processed.load(Ordering::Relaxed));
        }
    };

    if paths.len() < 64 {
        process_chunk(paths);
    } else {
        paths.par_chunks(cs).for_each(|chunk| {
            process_chunk(chunk);
            crate::parallelism::yield_between_batches(impact);
        });
    }

    BulkDeleteSummary {
        deleted: deleted.load(Ordering::Relaxed),
        errors: errors.into_inner().unwrap_or_default(),
    }
}

#[cfg(test)]
mod bulk_parallel_tests {
    use super::*;
    use std::fs;

    fn temp_fixture(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zap-bulk-{tag}-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cross_directory_bulk_files_parallel_removes_all_and_reports_errors() {
        let root = temp_fixture("files-many-dirs");
        let mut paths = Vec::new();
        for d in 0..20 {
            let sub = root.join(format!("dir_{d:02}"));
            fs::create_dir_all(&sub).unwrap();
            for f in 0..5 {
                let file = sub.join(format!("file_{f}.txt"));
                fs::write(&file, b"data").unwrap();
                paths.push(file);
            }
        }
        let missing = root.join("dir_00").join("does_not_exist.txt");
        paths.push(missing.clone());

        let summary = delete_file_roots_bulk_with_impact(
            &paths,
            false,
            false,
            None,
            crate::parallelism::Impact::Fast,
        );
        assert_eq!(summary.deleted, 100);
        assert_eq!(summary.errors.len(), 1);
        assert_eq!(summary.errors[0].0, missing);
        for d in 0..20 {
            let sub = root.join(format!("dir_{d:02}"));
            assert!(sub.exists(), "parent dir must remain");
            assert!(fs::read_dir(&sub).unwrap().next().is_none());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cross_directory_bulk_roots_parallel_removes_many_small_dirs() {
        let root = temp_fixture("roots-many-dirs");
        let mut paths = Vec::new();
        for d in 0..16 {
            let sub = root.join(format!("dir_{d:02}"));
            fs::create_dir_all(&sub).unwrap();
            for f in 0..4 {
                let file = sub.join(format!("item_{f}.bin"));
                fs::write(&file, b"payload").unwrap();
                paths.push(file);
            }
        }

        let errors =
            delete_roots_bulk(&paths, false, false, None, crate::parallelism::Impact::Fast);
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        for p in &paths {
            assert!(!p.exists(), "{} should be deleted", p.display());
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
