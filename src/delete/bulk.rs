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

/// Classify top-level roots in parallel (`symlink_metadata` once per path).
/// Symlinks and Windows reparse points (including directory junctions) are
/// placed in `files` so they are unlinked, never traversed.
pub fn partition_roots(paths: &[std::path::PathBuf]) -> RootPartition {
    enum Classified {
        File(FileRoot),
        Dir(std::path::PathBuf),
        Failed(std::path::PathBuf, String),
    }

    let classify = |path: &std::path::PathBuf| match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                let attrs = meta.file_attributes();
                let is_link = meta.file_type().is_symlink()
                    || (attrs & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0);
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
            #[cfg(not(windows))]
            {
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
        }
        Err(err) => Classified::Failed(path.clone(), err.to_string()),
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
    #[cfg(windows)]
    {
        delete_partitioned_files_windows(files, shred, allow_dangerous, bar, impact)
    }
    #[cfg(not(windows))]
    {
        let paths: Vec<std::path::PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        delete_paths_legacy(&paths, shred, allow_dangerous, bar, impact)
    }
}

#[cfg(windows)]
fn delete_partitioned_files_windows(
    files: &[FileRoot],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> BulkDeleteSummary {
    use std::collections::HashMap;
    use std::os::windows::ffi::OsStrExt;

    let deleted = AtomicU64::new(0);
    let processed = AtomicU64::new(0);
    let errors = Mutex::new(Vec::<(std::path::PathBuf, String)>::new());
    let cs = impact.batch_size();
    let remover = crate::tree_delete::EntryRemover::new(impact, shred);

    let mark_cancelled = |skipped: &[&FileRoot]| {
        if let Ok(mut guard) = errors.lock() {
            for item in skipped {
                guard.push((item.path.clone(), "cancelled by user".to_owned()));
            }
        }
    };

    let mut groups: HashMap<Option<&Path>, Vec<&FileRoot>> = HashMap::new();
    for file in files {
        groups.entry(file.path.parent()).or_default().push(file);
    }

    for (parent_opt, group) in groups {
        if crate::stop::is_stop_requested() {
            mark_cancelled(&group);
            continue;
        }
        let opened = parent_opt.and_then(|parent| {
            let canonical_parent =
                crate::protect::validate_parent_dir(parent, allow_dangerous).ok()?;
            let dir_handle = crate::winapi::DirHandle::open(parent).ok()?;
            Some((canonical_parent, dir_handle))
        });

        let Some((canonical_parent, dir_handle)) = opened else {
            let fallback_paths: Vec<std::path::PathBuf> =
                group.iter().map(|f| f.path.clone()).collect();
            let sub = delete_paths_legacy(&fallback_paths, shred, allow_dangerous, None, impact);
            deleted.fetch_add(sub.deleted, Ordering::Relaxed);
            if let Ok(mut guard) = errors.lock() {
                guard.extend(sub.errors);
            }
            let p = processed.fetch_add(group.len() as u64, Ordering::Relaxed) + group.len() as u64;
            if let Some(b) = bar {
                b.set_position(p);
            }
            continue;
        };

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
            if !is_link {
                crate::protect::check_child(&canonical_parent, name, allow_dangerous)?;
            }
            let name_w: Vec<u16> = name.encode_wide().collect();
            remover.remove(&dir_handle, &name_w, is_dir, is_link)
        };

        if group.len() < 64 {
            for (i, item) in group.iter().enumerate() {
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    mark_cancelled(&group[i..]);
                    break;
                }
                match delete_one(item) {
                    Ok(()) => {
                        deleted.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(err) => {
                        if let Ok(mut guard) = errors.lock() {
                            guard.push((item.path.clone(), err.to_string()));
                        }
                    }
                }
                let p = processed.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(b) = bar {
                    b.set_position(p);
                }
            }
            continue;
        }

        group.par_chunks(cs).for_each(|chunk| {
            if crate::stop::is_stop_requested() {
                mark_cancelled(chunk);
                return;
            }
            for (i, item) in chunk.iter().enumerate() {
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    mark_cancelled(&chunk[i..]);
                    break;
                }
                match delete_one(item) {
                    Ok(()) => {
                        deleted.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(err) => {
                        if let Ok(mut guard) = errors.lock() {
                            guard.push((item.path.clone(), err.to_string()));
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

    BulkDeleteSummary {
        deleted: deleted.load(Ordering::Relaxed),
        errors: errors.into_inner().unwrap_or_default(),
    }
}

fn delete_paths_legacy(
    paths: &[std::path::PathBuf],
    shred: bool,
    allow_dangerous: bool,
    bar: Option<&ProgressBar>,
    impact: crate::parallelism::Impact,
) -> BulkDeleteSummary {
    let deleted = AtomicU64::new(0);
    let processed = AtomicU64::new(0);
    let errors = Mutex::new(Vec::<(std::path::PathBuf, String)>::new());
    let cs = impact.batch_size();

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
                    crate::shred::shred_file(path, 3)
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
