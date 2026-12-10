use super::report::{failure_summary, lock_failures, push_failure, DeletionFailure};
use super::*;

/// Dispatch a single file/symlink entry to the appropriate delete fn.
#[inline]
fn delete_entry(
    entry: &ScannedEntry,
    shred: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    match &entry.kind {
        EntryKind::Symlink => delete_symlink_for(&entry.path, impact),
        EntryKind::File => {
            if shred {
                crate::shred::shred_file(&entry.path, 3)
            } else {
                remove_file_with_retry_impact(&entry.path, impact)
            }
        }
        EntryKind::Dir { .. } => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Shared helpers used by both pipeline and filtered paths
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
#[inline]
fn process_file_batch(
    chunk: &[ScannedEntry],
    shred: bool,
    error_count: &AtomicU64,
    failures: &Mutex<Vec<DeletionFailure>>,
    bar: Option<&ProgressBar>,
    processed_count: Option<&AtomicU64>,
    progress: Option<&(dyn Fn(u64) + Send + Sync)>,
    impact: crate::parallelism::Impact,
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
        if let Err(err) = delete_entry(entry, shred, impact) {
            if crate::stop::is_stop_requested() {
                return;
            }
            error_count.fetch_add(1, Ordering::Relaxed);
            push_failure(failures, &entry.path, &err);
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

/// `keep_non_empty`: a filtered run deliberately leaves files behind, so a
/// directory that still holds them is kept, not reported as a failure.
#[allow(clippy::too_many_arguments)]
fn delete_dir_batches(
    batches: &[crate::scan::DirBatch],
    error_count: &AtomicU64,
    failures: &Mutex<Vec<DeletionFailure>>,
    bar: Option<&ProgressBar>,
    processed_count: Option<&AtomicU64>,
    progress: Option<&(dyn Fn(u64) + Send + Sync)>,
    keep_non_empty: bool,
    impact: crate::parallelism::Impact,
) {
    for batch in batches {
        if crate::stop::is_stop_requested() {
            return;
        }
        let cs = chunk_size(batch.entries.len().max(1));
        batch.entries.par_chunks(cs).for_each(|chunk| {
            crate::stop::wait_if_paused();
            if crate::stop::is_stop_requested() {
                return;
            }
            for entry in chunk {
                match remove_dir_with_retry_impact(&entry.path, impact) {
                    Ok(()) => {}
                    Err(err)
                        if keep_non_empty && err.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                    Err(_) if crate::stop::is_stop_requested() => return,
                    Err(err) => {
                        error_count.fetch_add(1, Ordering::Relaxed);
                        push_failure(failures, &entry.path, &err);
                    }
                }
            }
            let chunk_len = chunk.len() as u64;
            if let Some(b) = bar {
                b.inc(chunk_len);
            }
            if let Some(count) = processed_count {
                let total = count.fetch_add(chunk_len, Ordering::Relaxed) + chunk_len;
                if let Some(cb) = progress {
                    cb(total);
                }
            }
        });
    }
}

/// `keep_non_empty_root`: see [`delete_dir_batches`]; the root of a filtered
/// run is removed only when nothing was kept inside it.
fn finalize(
    root: &Path,
    total_errors: u64,
    failures: &Mutex<Vec<DeletionFailure>>,
    bar: Option<ProgressBar>,
    keep_non_empty_root: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    if total_errors > 0 {
        if let Some(ref b) = bar {
            b.finish_with_message(format!("Failed ({total_errors} entries)"));
        }
        let failures = lock_failures(failures);
        return Err(io::Error::other(failure_summary(total_errors, &failures)));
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
    failures: &'a Mutex<Vec<DeletionFailure>>,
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
    let failures = Mutex::new(Vec::<DeletionFailure>::new());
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
        let deleter = crate::tree_delete::TreeDeleter::new(
            shred,
            impact,
            &sink,
            has_progress.then_some(&on_progress as &(dyn Fn(u64) + Sync)),
        );
        deleter.clear(&root);
        deleter.removed.load(Ordering::Relaxed)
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
// Pipeline delete (no filter active, non-Windows)
// ---------------------------------------------------------------------------

#[cfg_attr(windows, allow(dead_code))]
fn delete_directory_pipeline(
    path: &Path,
    bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    shred: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    // Both queues derive from the common worker budget. This keeps memory
    // bounded even when a machine exposes hundreds of logical CPUs.
    let workers = rayon::current_num_threads().min(crate::parallelism::MAX_WORKERS);
    let queue_cap = crate::parallelism::queue_capacity_for(workers, impact);
    let (scan_tx, scan_rx) = crossbeam_channel::bounded::<ScannedEntry>(queue_cap);

    // Keep only a small number of ready batches ahead of Rayon. An unbounded
    // queue could retain the whole tree when scanning outran a slow disk or
    // locked-file retries, defeating the bounded scan channel above.
    let ready_batches = workers.saturating_mul(2).clamp(4, 32);
    let (batch_tx, batch_rx) = crossbeam_channel::bounded::<Vec<ScannedEntry>>(ready_batches);

    // ── thread A: jwalk scan ──────────────────────────────────────────────
    let scan_path = path.to_path_buf();
    let scan_bar = bar.clone();
    let scan_thread = std::thread::spawn(move || -> io::Result<crate::scan::StreamScanResult> {
        scan_into_channel(&scan_path, &scan_tx, scan_bar.as_ref(), false)
        // scan_tx drops here → scan_rx will drain and close
    });

    // ── thread B: consumer — collects entries and pushes batches ─────────
    // This thread does NO blocking rayon work; it just accumulates and sends.
    let batch_size = impact.batch_size().min(queue_cap);
    let consumer_thread = std::thread::spawn(move || {
        let mut batch: Vec<ScannedEntry> = Vec::with_capacity(batch_size);
        for entry in &scan_rx {
            batch.push(entry);
            if batch.len() >= batch_size {
                let ready = std::mem::replace(&mut batch, Vec::with_capacity(batch_size));
                let _ = batch_tx.send(ready);
            }
        }
        if !batch.is_empty() {
            let _ = batch_tx.send(batch);
        }
        // batch_tx drops here → batch_rx closes
    });

    // ── rayon pool: drain batch_rx in parallel ────────────────────────────
    let file_errors = AtomicU64::new(0);
    let failures = Mutex::new(Vec::<DeletionFailure>::new());
    let file_done = Arc::new(AtomicU64::new(0));
    let monitor_stop = Arc::new(AtomicBool::new(false));
    let progress_monitor = bar.as_ref().map(|b| {
        let bar = b.clone();
        let file_done = Arc::clone(&file_done);
        let monitor_stop = Arc::clone(&monitor_stop);
        std::thread::spawn(move || {
            while !monitor_stop.load(Ordering::Acquire) {
                let deleted = file_done.load(Ordering::Relaxed);
                if deleted > 0 {
                    bar.set_message(format!("Scanning / deleting files ({deleted} deleted)"));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
    });

    // Stream batches into the rayon pool as they arrive so file deletion
    // overlaps with the scan (true pipelining). `par_bridge` keeps all
    // workers busy while the scan thread is still producing entries.
    let file_done_for_workers = Arc::clone(&file_done);
    let progress_ref = progress.as_deref();
    batch_rx.into_iter().par_bridge().for_each(|batch| {
        // Files are deleted while the scan bar is still active, so don't
        // touch the bar here — its position tracks scanned entries.
        process_file_batch(
            &batch,
            shred,
            &file_errors,
            &failures,
            None,
            Some(file_done_for_workers.as_ref()),
            progress_ref,
            impact,
        );
        crate::parallelism::yield_between_batches(impact);
    });
    monitor_stop.store(true, Ordering::Release);
    if let Some(handle) = progress_monitor {
        let _ = handle.join();
    }
    consumer_thread.join().ok();

    let scan_result = scan_thread
        .join()
        .map_err(|_| io::Error::other("scan thread panicked"))??;

    if let Some(ref b) = bar {
        b.set_message(format!(
            "Deleted files ({})",
            file_done.load(Ordering::Relaxed)
        ));
        b.set_style(
            ProgressStyle::default_bar()
                .template("{prefix} [{bar:40}] {pos}/{len} {per_sec} ETA {eta} {msg}")
                .unwrap()
                .progress_chars("#>-"),
        );
        b.set_length(scan_result.stats.dirs as u64 + 1);
        b.set_position(0);
        b.set_message(format!("Deleting dirs ({})", scan_result.stats.dirs));
    }

    // A file that could not be removed keeps its ancestors non-empty. That
    // failure is already reported once; counting every ancestor too would
    // bury it in a cascade (the Windows tree delete avoids it the same way).
    let dir_errors = AtomicU64::new(0);
    delete_dir_batches(
        &scan_result.dirs_by_depth,
        &dir_errors,
        &failures,
        bar.as_ref(),
        Some(file_done.as_ref()),
        progress_ref,
        file_errors.load(Ordering::Relaxed) > 0,
        impact,
    );

    let res = finalize(
        path,
        file_errors.load(Ordering::Relaxed) + dir_errors.load(Ordering::Relaxed),
        &failures,
        bar,
        false,
        impact,
    );
    if res.is_ok() {
        if let Some(cb) = progress_ref {
            cb(file_done.load(Ordering::Relaxed).saturating_add(1));
        }
    }
    res
}

// ---------------------------------------------------------------------------
// Filtered path (collect full plan first)
// ---------------------------------------------------------------------------

fn delete_directory_filtered(
    path: &Path,
    bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    filter: &FilterConfig,
    shred: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    let plan = if let Some(ref b) = bar {
        scan_directory_plan_with_bar_for_filter(path, b, filter)?
    } else {
        scan_directory_plan_for_filter(path, filter)?
    };
    let plan = plan.apply_filter(path, filter);

    if let Some(ref b) = bar {
        b.set_style(
            ProgressStyle::default_bar()
                .template("{prefix} [{bar:40}] {pos}/{len} {per_sec} ETA {eta} {msg}")
                .unwrap()
                .progress_chars("#>-"),
        );
        b.set_length((plan.stats.total_deletable() + 1) as u64);
        b.set_position(0);
        b.set_message(format!("Deleting files ({})", plan.files_and_links.len()));
    }

    let file_errors = AtomicU64::new(0);
    let failures = Mutex::new(Vec::<DeletionFailure>::new());
    let processed_count = AtomicU64::new(0);
    let progress_ref = progress.as_deref();

    let cs = chunk_size(plan.files_and_links.len().max(1));
    plan.files_and_links.par_chunks(cs).for_each(|chunk| {
        process_file_batch(
            chunk,
            shred,
            &file_errors,
            &failures,
            bar.as_ref(),
            Some(&processed_count),
            progress_ref,
            impact,
        );
    });

    if let Some(ref b) = bar {
        b.set_message(format!("Deleting dirs ({})", plan.stats.dirs));
    }

    let dir_errors = AtomicU64::new(0);
    delete_dir_batches(
        &plan.dirs_by_depth,
        &dir_errors,
        &failures,
        bar.as_ref(),
        Some(&processed_count),
        progress_ref,
        true,
        impact,
    );

    let res = finalize(
        path,
        file_errors.load(Ordering::Relaxed) + dir_errors.load(Ordering::Relaxed),
        &failures,
        bar,
        true,
        impact,
    );
    if res.is_ok() {
        if let Some(cb) = progress_ref {
            cb(processed_count.load(Ordering::Relaxed).saturating_add(1));
        }
    }
    res
}

// ---------------------------------------------------------------------------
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

    if filter.is_empty() {
        #[cfg(windows)]
        return delete_directory_fast(path, bar, progress, shred, impact);
        #[cfg(not(windows))]
        delete_directory_pipeline(path, bar, progress, shred, impact)
    } else {
        delete_directory_filtered(path, bar, progress, filter, shred, impact)
    }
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
        // The Windows tree delete scans inside the pool itself; only the
        // portable pipeline runs a separate scanner that needs a share.
        let workers = if cfg!(windows) && filter.is_empty() {
            total
        } else {
            crate::parallelism::delete_worker_count(total)
        };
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
