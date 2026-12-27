//! Deletion engine. `delete_path` is the entry point for one selected
//! path; the submodules hold the pieces:
//!
//! * `directory` - whole-tree deletion: the Windows handle-based fast path,
//!   the portable scan/delete pipeline and filtered runs;
//! * `bulk` - many top-level files in one Rayon pass;
//! * `preview` - what a run would remove, without changing anything;
//! * `retry` - single-entry removal with read-only and lock recovery;
//! * `report` - the capped failure list and its summary text.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use indicatif::{ProgressBar, ProgressStyle};
use rayon::iter::ParallelIterator;
use rayon::slice::ParallelSlice;

use crate::filter::FilterConfig;
use crate::protect::validate_delete_target;
use crate::scan::{EntryKind, ScannedEntry};
use crate::size::TreeStats;

mod bulk;
mod directory;
mod preview;
mod report;
pub(crate) mod retry;
use retry::{delete_symlink_for, remove_dir_with_retry_impact};
#[cfg(test)]
mod tests;

pub use bulk::{
    delete_file_roots_bulk, delete_file_roots_bulk_with_impact, delete_partitioned_dirs_bulk,
    delete_partitioned_dirs_bulk_with_progress, delete_partitioned_dirs_bulk_with_shred_passes,
    delete_partitioned_files_bulk, delete_partitioned_files_bulk_with_progress,
    delete_partitioned_files_bulk_with_shred_passes, delete_roots_bulk, partition_roots,
    partition_roots_no_size, BulkDeleteSummary, FileRoot, RootKind, RootPartition,
};
#[cfg(test)]
pub use directory::delete_directory;
use directory::delete_directory_inner;
pub use preview::{
    check_refusal, preview_only_empty, preview_path, preview_path_detailed, preview_paths,
    preview_recycle, PreviewError, PreviewMode, PreviewReport, RefusedPath,
};
pub use report::FailureCodes;
pub use retry::{
    delete_symlink, remove_dir_with_retry, remove_file_with_retry, remove_file_with_retry_impact,
    set_writable,
};

#[cfg(test)]
static TEST_REMOVE_FILE_FAILURE: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(test)]
pub fn set_test_remove_file_failure(path: Option<PathBuf>) {
    *TEST_REMOVE_FILE_FAILURE.lock().unwrap() = path;
}

#[cfg(test)]
pub(crate) fn is_injected_failure(path: &Path) -> bool {
    TEST_REMOVE_FILE_FAILURE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|p| p == path)
}

// ---------------------------------------------------------------------------
// DeleteOptions builder
// ---------------------------------------------------------------------------

pub struct DeleteOptions {
    pub threads: Option<usize>,
    pub impact: crate::parallelism::Impact,
    pub silent: bool,
    pub bar: Option<ProgressBar>,
    pub progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    pub allow_dangerous: bool,
    pub filter: FilterConfig,
    pub shred: bool,
    pub shred_passes: usize,
    pub only_empty: bool,
    pub recycle: bool,
    pub contents_only: bool,
    pub prune_empty: bool,
    pub instant_vacate: bool,
}

impl Default for DeleteOptions {
    fn default() -> Self {
        Self {
            threads: None,
            impact: crate::parallelism::Impact::default(),
            silent: false,
            bar: None,
            progress: None,
            allow_dangerous: false,
            filter: FilterConfig::default(),
            shred: false,
            shred_passes: crate::shred::DEFAULT_SHRED_PASSES,
            only_empty: false,
            recycle: false,
            contents_only: false,
            prune_empty: false,
            instant_vacate: false,
        }
    }
}

impl DeleteOptions {
    pub fn with_threads(mut self, threads: Option<usize>) -> Self {
        self.threads = threads;
        self
    }
    pub fn with_impact(mut self, impact: crate::parallelism::Impact) -> Self {
        self.impact = impact;
        self
    }
    pub fn silent(mut self) -> Self {
        self.silent = true;
        self
    }
    pub fn with_bar(mut self, bar: ProgressBar) -> Self {
        self.bar = Some(bar);
        self
    }
    pub fn with_progress(mut self, progress: Arc<dyn Fn(u64) + Send + Sync>) -> Self {
        self.progress = Some(progress);
        self
    }
    pub fn allow_dangerous(mut self) -> Self {
        self.allow_dangerous = true;
        self
    }
    pub fn with_filter(mut self, f: FilterConfig) -> Self {
        self.filter = f;
        self
    }
    pub fn shred(mut self) -> Self {
        self.shred = true;
        self
    }
    pub fn with_shred_passes(mut self, passes: usize) -> Self {
        self.shred_passes = crate::shred::clamp_shred_passes(passes);
        self
    }
    pub fn only_empty(mut self) -> Self {
        self.only_empty = true;
        self
    }
    pub fn recycle(mut self) -> Self {
        self.recycle = true;
        self
    }
    pub fn contents_only(mut self) -> Self {
        self.contents_only = true;
        self
    }
    pub fn prune_empty(mut self) -> Self {
        self.prune_empty = true;
        self
    }
    pub fn instant_vacate(mut self) -> Self {
        self.instant_vacate = true;
        self
    }
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Move several top-level paths to the Recycle Bin in a single shell call.
///
/// Each path goes through the same validation as `delete_path` (links and
/// filesystem roots are refused; protected paths require confirmation).
/// Valid paths are then recycled in one shell operation so Explorer shows a
/// single "Undo" entry; the shell reports each item's result separately.
#[cfg(windows)]
pub fn recycle_paths_validated(
    paths: &[std::path::PathBuf],
    allow_dangerous: bool,
) -> Vec<(std::path::PathBuf, io::Error)> {
    recycle_paths_validated_with_progress(paths, allow_dangerous, None)
}

/// Validated batch recycle with optional per-item progress `(done, total)`.
#[cfg(windows)]
pub fn recycle_paths_validated_with_progress(
    paths: &[std::path::PathBuf],
    allow_dangerous: bool,
    progress: Option<&(dyn Fn(u64, u64) + Sync)>,
) -> Vec<(std::path::PathBuf, io::Error)> {
    let mut errors: Vec<(std::path::PathBuf, io::Error)> = Vec::new();
    let mut to_recycle: Vec<&std::path::PathBuf> = Vec::with_capacity(paths.len());

    for path in paths {
        let target = match validate_delete_target(path, allow_dangerous) {
            Ok(target) => target,
            Err(err) => {
                errors.push((path.clone(), err));
                continue;
            }
        };
        if let Err(err) = ensure_recyclable(&target.metadata) {
            errors.push((path.clone(), err));
            continue;
        }
        to_recycle.push(path);
    }

    if to_recycle.is_empty() {
        return errors;
    }

    match crate::recycle::recycle_paths(&to_recycle, progress) {
        Ok(failures) => errors.extend(failures),
        // The operation could not even start: every path failed with it.
        Err(err) => {
            for path in to_recycle {
                errors.push((path.clone(), io::Error::new(err.kind(), err.to_string())));
            }
        }
    }

    errors
}

// Recycle must never degrade to unlink, including for junctions.
#[cfg(windows)]
fn ensure_recyclable(metadata: &std::fs::Metadata) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    if metadata.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot safely recycle this link or reparse point; left untouched",
        ));
    }
    Ok(())
}

pub fn delete_path(path: &Path, opts: DeleteOptions) -> io::Result<()> {
    delete_path_outcome(path, opts).map(|_| ())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Completed,
    Skipped,
}

pub fn delete_path_outcome(path: &Path, opts: DeleteOptions) -> io::Result<DeleteOutcome> {
    if opts.recycle && (opts.shred || opts.only_empty || !opts.filter.is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Recycle Bin mode cannot be combined with filters, --shred or --only-empty",
        ));
    }
    if opts.recycle && opts.contents_only {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Recycle Bin mode cannot be combined with --contents-only",
        ));
    }
    if opts.only_empty && !opts.filter.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--only-empty cannot be combined with filters",
        ));
    }
    if opts.only_empty && opts.contents_only {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--only-empty cannot be combined with --contents-only",
        ));
    }
    #[cfg(not(windows))]
    if opts.recycle {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Recycle Bin is available only on Windows; nothing was removed",
        ));
    }

    #[cfg(windows)]
    if opts.recycle {
        let target = validate_delete_target(path, opts.allow_dangerous)?;
        ensure_recyclable(&target.metadata)?;
        let bar = opts.bar.clone();
        let progress = move |done: u64, total: u64| {
            if let Some(ref b) = bar {
                b.set_length(total);
                b.set_position(done);
            }
        };
        return crate::recycle::recycle_path(path, Some(&progress))
            .map(|_| DeleteOutcome::Completed);
    }

    delete_path_inner(path, opts)
}

fn delete_path_inner(path: &Path, mut opts: DeleteOptions) -> io::Result<DeleteOutcome> {
    let target = validate_delete_target(path, opts.allow_dangerous)?;
    let metadata = target.metadata;

    if opts.only_empty && !metadata.is_dir() {
        if !opts.silent {
            eprintln!("Skipping non-directory (--only-empty): {}", path.display());
        }
        return Ok(DeleteOutcome::Skipped);
    }
    #[cfg(windows)]
    let is_link = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let is_link = metadata.file_type().is_symlink();
    if opts.contents_only && (is_link || !metadata.is_dir()) {
        if !opts.silent {
            eprintln!(
                "Skipping non-directory (--contents-only): {}",
                path.display()
            );
        }
        return Ok(DeleteOutcome::Skipped);
    }
    if is_link {
        if opts.only_empty || !link_matches(path, &metadata, &opts.filter) {
            return Ok(DeleteOutcome::Skipped);
        }
        return delete_symlink_for(path, opts.impact).map(|_| DeleteOutcome::Completed);
    }

    if metadata.is_dir() {
        if opts.only_empty {
            // Use `remove_dir` semantics: it only succeeds on empty
            // directories, atomically. Checking emptiness separately and
            // then deleting would race with concurrent file creation.
            return match remove_dir_with_retry_impact(path, opts.impact) {
                Ok(()) => {
                    if let Some(ref b) = opts.bar {
                        b.finish_with_message("Deleted");
                    }
                    Ok(DeleteOutcome::Completed)
                }
                Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {
                    if let Some(ref b) = opts.bar {
                        b.finish_with_message("Skipped - directory is not empty");
                    } else if !opts.silent {
                        eprintln!("Skipping non-empty directory: {}", path.display());
                    }
                    Ok(DeleteOutcome::Skipped)
                }
                Err(e) => Err(e),
            };
        }
        // The streaming walker reports a final count even for zero matches.
        // Do not re-probe the path after deletion: it may have been replaced.
        let removed = if opts.filter.is_empty() {
            None
        } else {
            let count = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let saved = count.clone();
            let callback = opts.progress.take();
            opts.progress = Some(Arc::new(move |done| {
                saved.store(done, std::sync::atomic::Ordering::Relaxed);
                if let Some(cb) = &callback {
                    cb(done);
                }
            }));
            Some(count)
        };
        delete_directory_inner(
            path,
            target.canonical.as_deref(),
            opts.threads,
            opts.silent,
            opts.bar,
            opts.progress,
            &opts.filter,
            opts.shred,
            crate::shred::clamp_shred_passes(opts.shred_passes),
            opts.contents_only,
            opts.prune_empty,
            opts.impact,
        )?;
        Ok(
            if removed.is_some_and(|n| n.load(std::sync::atomic::Ordering::Relaxed) == 0) {
                DeleteOutcome::Skipped
            } else {
                DeleteOutcome::Completed
            },
        )
    } else if metadata.is_file() {
        // Top-level file roots must respect --include/--exclude/--min-size
        // filters just like files found inside directory roots.
        if !opts.filter.is_empty() {
            let base = path.parent().unwrap_or_else(|| Path::new(""));
            let matches = opts.filter.matches_relative(
                path,
                base,
                true,
                Some(metadata.len()),
                metadata.modified().ok(),
            );
            if !matches {
                if let Some(ref b) = opts.bar {
                    b.finish_with_message("Skipped - excluded by filter");
                } else if !opts.silent {
                    eprintln!("Skipping (excluded by filter): {}", path.display());
                }
                return Ok(DeleteOutcome::Skipped);
            }
        }
        if opts.shred {
            crate::shred::shred_file(path, crate::shred::clamp_shred_passes(opts.shred_passes))
        } else {
            remove_file_with_retry_impact(path, opts.impact)
        }
        .map(|_| DeleteOutcome::Completed)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unsupported filesystem entry: {}", path.display()),
        ))
    }
}

fn link_matches(path: &Path, metadata: &std::fs::Metadata, filter: &FilterConfig) -> bool {
    filter.is_empty()
        || filter.min_size.is_none()
            && filter.matches_relative(
                path,
                path.parent().unwrap_or_else(|| Path::new("")),
                false,
                None,
                metadata.modified().ok(),
            )
}
