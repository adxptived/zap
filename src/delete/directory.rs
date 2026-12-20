use super::report::{lock_failures, push_failure, FailureReport};
use super::*;
use crate::scan::SelectedEntry;

struct BatchRemover {
    #[cfg(windows)]
    native: crate::tree_delete::EntryRemover,
    #[cfg(not(windows))]
    shred: bool,
    #[cfg(not(windows))]
    impact: crate::parallelism::Impact,
}
impl BatchRemover {
    fn remove(&self, item: &SelectedEntry) -> io::Result<()> {
        let entry: &ScannedEntry = &item.entry;
        #[cfg(windows)]
        {
            if matches!(entry.kind, EntryKind::Dir { .. }) {
                return self.native.delete_open_dir(&item.handle);
            }
            self.native.remove(
                &item.handle,
                &item.name,
                item.is_dir,
                matches!(entry.kind, EntryKind::Symlink),
            )
        }
        #[cfg(not(windows))]
        {
            let impact = self.impact;
            let shred = self.shred;

            match &entry.kind {
                EntryKind::Symlink => delete_symlink_for(&entry.path, impact),
                EntryKind::File => {
                    if shred {
                        crate::shred::shred_file(&entry.path, 3)
                    } else {
                        remove_file_with_retry_impact(&entry.path, impact)
                    }
                }
                EntryKind::Dir { .. } => remove_dir_with_retry_impact(&entry.path, impact),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shared helpers used by both pipeline and filtered paths
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
#[inline]
fn process_file_batch(
    chunk: &[SelectedEntry],
    remover: &BatchRemover,
    error_count: &AtomicU64,
    failures: &Mutex<FailureReport>,
    bar: Option<&ProgressBar>,
    processed_count: Option<&AtomicU64>,
    progress: Option<&(dyn Fn(u64) + Send + Sync)>,
) {
    // Honour pause and Ctrl+C between batches so huge deletions pause/stop
    // promptly. `wait_if_paused` is a single atomic load when not paused.
    crate::stop::wait_if_paused();
    if crate::stop::is_stop_requested() {
        return;
    }
    for entry in chunk {
        if crate::stop::is_stop_requested() {
            return;
        }
        if let Err(err) = remover.remove(entry) {
            if crate::stop::is_stop_requested() {
                return;
            }
            error_count.fetch_add(1, Ordering::Relaxed);
            push_failure(failures, &entry.entry.path, &err);
        }
    }
    let processed = chunk.len() as u64;
    if let Some(b) = bar {
        b.inc(processed);
    }
    if let Some(count) = processed_count {
        let total = count.fetch_add(processed, Ordering::Relaxed) + processed;
        if let Some(cb) = progress {
            cb(total);
        }
    }
}

/// A filtered run deliberately leaves unmatched entries behind.
fn finalize(
    root: &Path,
    total_errors: u64,
    failures: &Mutex<FailureReport>,
    bar: Option<ProgressBar>,
    keep_non_empty_root: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    if total_errors > 0 {
        if let Some(ref b) = bar {
            b.finish_with_message(format!("Failed ({total_errors} entries)"));
        }
        let failures = lock_failures(failures);
        return Err(io::Error::other(failures.summary()));
    }

    if crate::stop::is_stop_requested() {
        if let Some(ref b) = bar {
            b.finish_with_message("Cancelled");
        }
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "cancelled by user",
        ));
    }

    match remove_dir_with_retry_impact(root, impact) {
        Ok(()) => {
            if let Some(ref b) = bar {
                b.inc(1);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) if keep_non_empty_root && e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
        Err(e) => {
            if let Some(ref b) = bar {
                b.finish_and_clear();
            }
            return Err(e);
        }
    }

    if let Some(ref b) = bar {
        b.finish_with_message("Deleted");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows fast tree delete (no filter active)
// ---------------------------------------------------------------------------

#[cfg(windows)]
struct CountingSink<'a> {
    errors: &'a AtomicU64,
    failures: &'a Mutex<FailureReport>,
}

#[cfg(windows)]
impl crate::tree_delete::FailureSink for CountingSink<'_> {
    fn record(&self, path: &Path, err: &io::Error) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        push_failure(self.failures, path, err);
    }
}

/// Recursive parallel delete: see `tree_delete` for the design. The bar
/// position counts removed entries; callers that know the tree size (the
/// GUI's background size pass) turn it into a real percentage.
#[cfg(windows)]
fn delete_directory_fast(
    path: &Path,
    bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    shred: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    // Absolute paths let the Win32 layer add the `\\?\` long-path prefix.
    let root = std::path::absolute(path)?;
    if let Some(ref b) = bar {
        b.set_style(
            ProgressStyle::default_spinner()
                .template("{prefix} {spinner} {msg} {pos} entries ({per_sec})")
                .unwrap(),
        );
        b.set_message("Deleting");
        b.enable_steady_tick(std::time::Duration::from_millis(120));
    }

    let errors = AtomicU64::new(0);
    let failures = Mutex::new(FailureReport::default());
    let sink = CountingSink {
        errors: &errors,
        failures: &failures,
    };
    let has_progress = bar.is_some() || progress.is_some();
    let progress_bar = bar.clone();
    let progress_cb = progress;
    let on_progress = move |removed: u64| {
        if let Some(ref b) = progress_bar {
            b.set_position(removed);
        }
        if let Some(ref cb) = progress_cb {
            cb(removed);
        }
    };
    let final_removed = {
        let removed = AtomicU64::new(0);
        let deleter = crate::tree_delete::TreeDeleter::new(
            shred,
            impact,
            &sink,
            &removed,
            has_progress.then_some(&on_progress as &(dyn Fn(u64) + Sync)),
        );
        deleter.clear(&root);
        removed.load(Ordering::Relaxed)
    };
    if has_progress {
        on_progress(final_removed);
    }

    let res = finalize(
        path,
        errors.load(Ordering::Relaxed),
        &failures,
        bar,
        false,
        impact,
    );
    if res.is_ok() && has_progress {
        on_progress(final_removed.saturating_add(1));
    }
    res
}

// ---------------------------------------------------------------------------
// Portable tree deletion and all filtered runs use the same post-order
// walker as preview. Drain bounded leaf batches before removing a directory.
// No unbounded full-tree plan; siblings never accumulate beyond one batch.
// The Windows unfiltered path keeps its native handle-relative fast path.
fn delete_directory_streaming(
    path: &Path,
    bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    filter: &FilterConfig,
    shred: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    const MAX_BATCH_PATH_BYTES: usize = 1024 * 1024;
    let remover = BatchRemover {
        #[cfg(windows)]
        native: crate::tree_delete::EntryRemover::new(impact, shred),
        #[cfg(not(windows))]
        shred,
        #[cfg(not(windows))]
        impact,
    };
    let workers = rayon::current_num_threads().max(1);
    let capacity = crate::parallelism::queue_capacity_for(workers, impact);
    let failures = Mutex::new(FailureReport::default());
    let errors = AtomicU64::new(0);
    let processed = AtomicU64::new(0);
    let mut pending = Vec::with_capacity(capacity);
    let mut dirs = Vec::new();
    let mut bytes = 0usize;
    let progress_ref = progress.as_deref();
    if let Some(b) = &bar {
        b.unset_length();
        b.set_message("Deleting");
    }
    let files = |items: &mut Vec<SelectedEntry>| {
        if items.is_empty() {
            return;
        }
        let process = |chunk: &[SelectedEntry]| {
            process_file_batch(
                chunk,
                &remover,
                &errors,
                &failures,
                bar.as_ref(),
                Some(&processed),
                progress_ref,
            )
        };
        if workers > 1 && items.len() >= 32 {
            items
                .par_chunks(items.len().div_ceil(workers).clamp(16, impact.batch_size()))
                .for_each(process);
        } else {
            process(items);
        }
        items.clear();
    };
    // Pool tiny folders into the same bounded page. All files in this
    // page finish first. Directories remain in post-order, so no parent
    // is removed before a child (even across consecutive pages).
    let flush =
        |pending: &mut Vec<SelectedEntry>, dirs: &mut Vec<SelectedEntry>| -> io::Result<()> {
            files(pending);
            for entry in dirs.drain(..) {
                if crate::scan::stop_checkpoint() {
                    return Err(crate::scan::interrupted());
                }
                if matches!(entry.entry.kind, EntryKind::Dir { depth: 0 })
                    && errors.load(Ordering::Relaxed) != 0
                {
                    continue;
                }
                match remover.remove(&entry) {
                    Ok(()) => {
                        let n = processed.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Some(b) = &bar {
                            b.inc(1);
                        }
                        if let Some(cb) = progress_ref {
                            cb(n);
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err)
                        if err.kind() == io::ErrorKind::DirectoryNotEmpty
                            && (!filter.is_empty() || errors.load(Ordering::Relaxed) > 0) => {}
                    Err(err) => {
                        errors.fetch_add(1, Ordering::Relaxed);
                        push_failure(&failures, &entry.entry.path, &err);
                    }
                }
            }
            Ok(())
        };
    let remove_root = crate::scan::visit_for_delete(path, filter, |entry| {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        let cost = entry.entry.path.as_os_str().len();
        if bytes.saturating_add(cost) > MAX_BATCH_PATH_BYTES {
            flush(&mut pending, &mut dirs)?;
            bytes = 0;
        }
        bytes += cost;
        match entry.entry.kind {
            EntryKind::Dir { .. } => dirs.push(entry),
            EntryKind::File | EntryKind::Symlink => pending.push(entry),
        }
        if pending.len() + dirs.len() >= capacity {
            flush(&mut pending, &mut dirs)?;
            bytes = 0;
            crate::parallelism::yield_between_batches(impact);
        }
        Ok(())
    })
    .map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound && !matches!(path.try_exists(), Ok(false)) {
            io::Error::other("an entry disappeared while scanning; check the remaining selection")
        } else {
            e
        }
    })?;
    flush(&mut pending, &mut dirs)?;
    if !remove_root && errors.load(Ordering::Relaxed) == 0 {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        if let Some(b) = bar {
            b.finish_with_message("Filtered selection processed");
        }
        if let Some(cb) = progress_ref {
            cb(processed.load(Ordering::Relaxed));
        }
        return Ok(());
    }
    let result = finalize(
        path,
        errors.load(Ordering::Relaxed),
        &failures,
        bar,
        !filter.is_empty(),
        impact,
    );
    if result.is_ok() {
        if let Some(cb) = progress_ref {
            cb(processed.load(Ordering::Relaxed).saturating_add(1));
        }
    }
    result
}

// Pool dispatcher
// ---------------------------------------------------------------------------

fn delete_directory_pool_inner(
    path: &Path,
    silent: bool,
    external_bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    filter: &FilterConfig,
    shred: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    let bar: Option<ProgressBar> = if silent {
        None
    } else {
        let b = external_bar.unwrap_or_else(ProgressBar::new_spinner);
        b.set_style(
            ProgressStyle::default_spinner()
                .template("{prefix} {msg} {pos} entries")
                .unwrap(),
        );
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        b.set_prefix(name);
        Some(b)
    };

    if let Some(ref b) = bar {
        b.set_message("Scanning");
    }

    #[cfg(windows)]
    if filter.is_empty() {
        return delete_directory_fast(path, bar, progress, shred, impact);
    }
    delete_directory_streaming(path, bar, progress, filter, shred, impact)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn delete_directory_inner(
    path: &Path,
    threads: Option<usize>,
    silent: bool,
    external_bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    filter: &FilterConfig,
    shred: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    if let Some(count) = threads {
        let total = crate::parallelism::worker_count_for(Some(count), impact);
        // The streaming walker runs in the same pool as its bounded batches.
        let workers = total;
        let pool = crate::parallelism::deletion_pool(Some(workers), impact)
            .map_err(|err| io::Error::other(err.to_string()))?;
        return pool.install(|| {
            delete_directory_pool_inner(path, silent, external_bar, progress, filter, shred, impact)
        });
    }
    delete_directory_pool_inner(path, silent, external_bar, progress, filter, shred, impact)
}

#[cfg(test)]
pub fn delete_directory(path: &Path, threads: Option<usize>) -> io::Result<()> {
    delete_directory_inner(
        path,
        threads,
        false,
        None,
        None,
        &FilterConfig::default(),
        false,
        crate::parallelism::Impact::Balanced,
    )
}

#[cfg(all(windows, test))]
#[test]
fn filtered_batch_keeps_renamed_parent_pinned() {
    use std::fs;
    let fixture = std::env::temp_dir().join(format!(
        "zap-filter-swap-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::create_dir(&fixture).unwrap();
    let root = fixture.join("root");
    let moved = fixture.join("moved");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file.bin"), b"selected").unwrap();
    let mut queue = Vec::new();
    crate::scan::visit_for_delete(
        &root,
        &FilterConfig {
            min_size: Some(1),
            ..Default::default()
        },
        |item| {
            queue.push(item);
            Ok(())
        },
    )
    .unwrap();
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file.bin"), b"replacement").unwrap();
    let remover = BatchRemover {
        native: crate::tree_delete::EntryRemover::new(crate::parallelism::Impact::Balanced, true),
    };
    for item in queue {
        remover.remove(&item).unwrap();
    }
    assert!(!moved.exists());
    assert_eq!(fs::read(root.join("file.bin")).unwrap(), b"replacement");
    fs::remove_dir_all(fixture).unwrap();
}
