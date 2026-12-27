use super::report::{lock_failures, push_failure, FailureReport};
use super::*;
use crate::scan::SelectedEntry;

struct BatchRemover {
    #[cfg(windows)]
    native: crate::tree_delete::EntryRemover,
    #[cfg(not(windows))]
    shred: bool,
    #[cfg(not(windows))]
    shred_passes: usize,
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
            let shred_passes = self.shred_passes;

            match &entry.kind {
                EntryKind::Symlink => delete_symlink_for(&entry.path, impact),
                EntryKind::File => {
                    if shred {
                        crate::shred::shred_file(&entry.path, shred_passes)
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
    let mut removed = 0;
    for entry in chunk {
        if crate::stop::is_stop_requested() {
            break;
        }
        if let Err(err) = remover.remove(entry) {
            if err.kind() == io::ErrorKind::NotFound {
                continue;
            }
            if crate::stop::is_stop_requested() {
                break;
            }
            error_count.fetch_add(1, Ordering::Relaxed);
            push_failure(failures, &entry.entry.path, &err);
        } else {
            removed += 1;
        }
    }
    let processed: u64 = removed;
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
/// When `keep_root` is true (`--contents-only`), the root directory itself is
/// never removed.
fn finalize(
    root: &Path,
    total_errors: u64,
    failures: &Mutex<FailureReport>,
    bar: Option<ProgressBar>,
    keep_non_empty_root: bool,
    keep_root: bool,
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

    if !keep_root {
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
#[allow(clippy::too_many_arguments)]
fn delete_directory_fast(
    path: &Path,
    validated: Option<&Path>,
    bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    shred: bool,
    shred_passes: usize,
    contents_only: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    // Absolute paths let the Win32 layer add the `\\?\` long-path prefix.
    let root = std::path::absolute(path)?;
    // One handle serves the check, the traversal and (unless contents_only) the
    // final removal.
    let (handle, can_delete) = if contents_only {
        (crate::winapi::DirHandle::open(&root)?, false)
    } else {
        match crate::winapi::DirHandle::open_for_delete(&root) {
            Ok(handle) => (handle, true),
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
            {
                (crate::winapi::DirHandle::open(&root)?, false)
            }
            Err(err) => return Err(err),
        }
    };
    handle.ensure_validated(validated)?;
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
    let (final_removed, root_result) = {
        let removed = AtomicU64::new(0);
        let deleter = crate::tree_delete::TreeDeleter::new(
            shred,
            impact,
            &sink,
            &removed,
            has_progress.then_some(&on_progress as &(dyn Fn(u64) + Sync)),
        )
        .with_shred_passes(shred_passes);
        let emptied = deleter.clear_open(&handle, &root);
        let root_result =
            (!contents_only && emptied && can_delete && errors.load(Ordering::Relaxed) == 0)
                .then(|| deleter.delete_open_root(&handle));
        (removed.load(Ordering::Relaxed), root_result)
    };
    drop(handle);
    if has_progress {
        on_progress(final_removed);
    }

    let res = match root_result {
        Some(Ok(())) => {
            if let Some(ref b) = bar {
                b.finish_with_message("Deleted");
            }
            Ok(())
        }
        // Not attempted (including contents_only), or a read-only root on a
        // volume without POSIX delete.
        _ => finalize(
            path,
            errors.load(Ordering::Relaxed),
            &failures,
            bar,
            false,
            contents_only,
            impact,
        ),
    };
    if res.is_ok() && has_progress && !contents_only {
        on_progress(final_removed.saturating_add(1));
    }
    res
}

/// Bottom-up pass after a filtered deletion to remove subdirectories that are
/// now empty, without removing `root` itself and without traversing symlinks,
/// reparse points, or excluded paths.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn prune_empty_subdirs(
    root: &Path,
    validated: Option<&Path>,
    filter: &FilterConfig,
    remover: &BatchRemover,
    processed: &AtomicU64,
    bar: Option<&ProgressBar>,
    progress: Option<&(dyn Fn(u64) + Send + Sync)>,
    _impact: crate::parallelism::Impact,
) -> io::Result<()> {
    struct Frame {
        path: PathBuf,
        name: Vec<u16>,
        dir: crate::winapi::DirHandle,
        has_delete_access: bool,
        listing: crate::winapi::DirListing,
        has_remaining: bool,
    }

    enum StepOutcome {
        Done,
        Continue,
        Push(Frame),
    }

    let root_abs = std::path::absolute(root)?;
    let root_handle = match crate::winapi::DirHandle::open(&root_abs) {
        Ok(dir) => dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    root_handle.ensure_validated(validated)?;

    let mut stack = vec![Frame {
        path: root.to_path_buf(),
        name: Vec::new(),
        dir: root_handle,
        has_delete_access: false,
        listing: crate::winapi::DirListing::default(),
        has_remaining: false,
    }];

    loop {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        let depth = stack.len();
        let outcome = {
            let current = stack.last_mut().expect("root frame remains until return");
            match current.listing.next(&current.dir) {
                Ok(Some(raw)) => {
                    let child_path = crate::winapi::join_wide(&current.path, raw.name);
                    if raw.is_reparse_point()
                        || !raw.is_dir()
                        || filter.excludes_path(&child_path, root)
                        || depth >= crate::scan::DEPTH_LIMIT
                    {
                        current.has_remaining = true;
                        StepOutcome::Continue
                    } else {
                        let opened = match current.dir.open_child_for_delete(raw.name) {
                            Ok(h) => Ok((h, true)),
                            Err(err)
                                if err.kind() == io::ErrorKind::PermissionDenied
                                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
                            {
                                current.dir.open_child(raw.name).map(|h| (h, false))
                            }
                            Err(err) => Err(err),
                        };
                        match opened {
                            Ok((child_dir, has_delete_access)) => StepOutcome::Push(Frame {
                                path: child_path,
                                name: raw.name.to_vec(),
                                dir: child_dir,
                                has_delete_access,
                                listing: crate::winapi::DirListing::default(),
                                has_remaining: false,
                            }),
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                                StepOutcome::Continue
                            }
                            Err(_) => {
                                current.has_remaining = true;
                                StepOutcome::Continue
                            }
                        }
                    }
                }
                Ok(None) => StepOutcome::Done,
                Err(err) if err.kind() == io::ErrorKind::NotFound => StepOutcome::Done,
                Err(_) => {
                    current.has_remaining = true;
                    StepOutcome::Done
                }
            }
        };

        match outcome {
            StepOutcome::Continue => {}
            StepOutcome::Push(frame) => stack.push(frame),
            StepOutcome::Done => {
                let finished = stack.pop().expect("current frame exists");
                let Some(parent) = stack.last_mut() else {
                    return Ok(());
                };
                if finished.has_remaining {
                    drop(finished.dir);
                    parent.has_remaining = true;
                    continue;
                }
                let removed = if finished.has_delete_access {
                    match remover.native.delete_open_dir(&finished.dir) {
                        Ok(()) => {
                            drop(finished.dir);
                            Ok(true)
                        }
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {
                            drop(finished.dir);
                            Ok(false)
                        }
                        Err(err) if err.kind() == io::ErrorKind::DirectoryNotEmpty => {
                            drop(finished.dir);
                            Err(err)
                        }
                        Err(_) => {
                            drop(finished.dir);
                            match remover
                                .native
                                .remove(&parent.dir, &finished.name, true, false)
                            {
                                Ok(()) => Ok(true),
                                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
                                Err(err) => Err(err),
                            }
                        }
                    }
                } else {
                    drop(finished.dir);
                    match remover
                        .native
                        .remove(&parent.dir, &finished.name, true, false)
                    {
                        Ok(()) => Ok(true),
                        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
                        Err(err) => Err(err),
                    }
                };
                match removed {
                    Ok(true) => {
                        let n = processed.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Some(b) = bar {
                            b.inc(1);
                        }
                        if let Some(cb) = progress {
                            cb(n);
                        }
                    }
                    Ok(false) => {}
                    Err(_) => {
                        parent.has_remaining = true;
                    }
                }
            }
        }
    }
}

/// Bottom-up pass after a filtered deletion to remove subdirectories that are
/// now empty, without removing `root` itself and without traversing symlinks
/// or excluded paths.
#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
fn prune_empty_subdirs(
    root: &Path,
    _validated: Option<&Path>,
    filter: &FilterConfig,
    _remover: &BatchRemover,
    processed: &AtomicU64,
    bar: Option<&ProgressBar>,
    progress: Option<&(dyn Fn(u64) + Send + Sync)>,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    struct Frame {
        path: PathBuf,
        stream: std::fs::ReadDir,
        has_remaining: bool,
    }

    enum StepOutcome {
        Done,
        Continue,
        Push(Frame),
    }

    let root_stream = match std::fs::read_dir(root) {
        Ok(stream) => stream,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let mut stack = vec![Frame {
        path: root.to_path_buf(),
        stream: root_stream,
        has_remaining: false,
    }];

    loop {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        let depth = stack.len();
        let outcome = {
            let current = stack.last_mut().expect("root frame remains until return");
            match current.stream.next() {
                None => StepOutcome::Done,
                Some(Err(_)) => {
                    current.has_remaining = true;
                    StepOutcome::Continue
                }
                Some(Ok(entry)) => {
                    let child_path = entry.path();
                    match std::fs::symlink_metadata(&child_path) {
                        Err(err) if err.kind() == io::ErrorKind::NotFound => StepOutcome::Continue,
                        Err(_) => {
                            current.has_remaining = true;
                            StepOutcome::Continue
                        }
                        Ok(meta) => {
                            if meta.file_type().is_symlink()
                                || !meta.is_dir()
                                || filter.excludes_path(&child_path, root)
                                || depth >= crate::scan::DEPTH_LIMIT
                            {
                                current.has_remaining = true;
                                StepOutcome::Continue
                            } else {
                                match std::fs::read_dir(&child_path) {
                                    Ok(stream) => StepOutcome::Push(Frame {
                                        path: child_path,
                                        stream,
                                        has_remaining: false,
                                    }),
                                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                                        StepOutcome::Continue
                                    }
                                    Err(_) => {
                                        current.has_remaining = true;
                                        StepOutcome::Continue
                                    }
                                }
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
                let finished = stack.pop().expect("current frame exists");
                let Some(parent) = stack.last_mut() else {
                    return Ok(());
                };
                if finished.has_remaining {
                    parent.has_remaining = true;
                    continue;
                }
                match remove_dir_with_retry_impact(&finished.path, impact) {
                    Ok(()) => {
                        let n = processed.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Some(b) = bar {
                            b.inc(1);
                        }
                        if let Some(cb) = progress {
                            cb(n);
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => {
                        parent.has_remaining = true;
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Portable tree deletion and all filtered runs use the same post-order
// walker as preview. Drain bounded leaf batches before removing a directory.
// No unbounded full-tree plan; siblings never accumulate beyond one batch.
// The Windows unfiltered path keeps its native handle-relative fast path.
#[allow(clippy::too_many_arguments)]
fn delete_directory_streaming(
    path: &Path,
    validated: Option<&Path>,
    bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    filter: &FilterConfig,
    shred: bool,
    shred_passes: usize,
    contents_only: bool,
    prune_empty: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    const MAX_BATCH_PATH_BYTES: usize = 1024 * 1024;
    let remover = BatchRemover {
        #[cfg(windows)]
        native: crate::tree_delete::EntryRemover::with_shred_passes(impact, shred, shred_passes),
        #[cfg(not(windows))]
        shred,
        #[cfg(not(windows))]
        shred_passes,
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
                    && (contents_only || errors.load(Ordering::Relaxed) != 0)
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
    let record = |path: &Path, err: &io::Error| {
        errors.fetch_add(1, Ordering::Relaxed);
        push_failure(&failures, path, err);
    };
    let select = |entry: SelectedEntry| {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        if contents_only && matches!(entry.entry.kind, EntryKind::Dir { depth: 0 }) {
            return Ok(());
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
    };
    let scanned =
        crate::scan::visit_for_delete(path, validated, filter, select, record).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound && !matches!(path.try_exists(), Ok(false)) {
                io::Error::other(
                    "an entry disappeared while scanning; check the remaining selection",
                )
            } else {
                e
            }
        });
    let remove_root = match scanned {
        Ok(remove_root) => remove_root,
        Err(err) if err.kind() == io::ErrorKind::Interrupted => return Err(err),
        // The walk cannot continue, but entries already selected still have to
        // be processed and earlier failures reported.
        Err(err) => {
            flush(&mut pending, &mut dirs)?;
            if errors.load(Ordering::Relaxed) == 0 {
                return Err(err);
            }
            record(path, &err);
            false
        }
    };
    flush(&mut pending, &mut dirs)?;
    if !filter.is_empty() && prune_empty && !crate::stop::is_stop_requested() {
        prune_empty_subdirs(
            path,
            validated,
            filter,
            &remover,
            &processed,
            bar.as_ref(),
            progress_ref,
            impact,
        )?;
    }
    let keep_root = contents_only || !remove_root;
    if keep_root && errors.load(Ordering::Relaxed) == 0 {
        if crate::scan::stop_checkpoint() {
            return Err(crate::scan::interrupted());
        }
        if let Some(b) = bar {
            let msg = if filter.is_empty() {
                "Deleted"
            } else {
                "Filtered selection processed"
            };
            b.finish_with_message(msg);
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
        contents_only,
        impact,
    );
    if result.is_ok() && !contents_only {
        if let Some(cb) = progress_ref {
            cb(processed.load(Ordering::Relaxed).saturating_add(1));
        }
    }
    result
}

// Pool dispatcher
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn delete_directory_pool_inner(
    path: &Path,
    validated: Option<&Path>,
    silent: bool,
    external_bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    filter: &FilterConfig,
    shred: bool,
    shred_passes: usize,
    contents_only: bool,
    prune_empty: bool,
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
        return delete_directory_fast(
            path,
            validated,
            bar,
            progress,
            shred,
            shred_passes,
            contents_only,
            impact,
        );
    }
    delete_directory_streaming(
        path,
        validated,
        bar,
        progress,
        filter,
        shred,
        shred_passes,
        contents_only,
        prune_empty,
        impact,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn delete_directory_inner(
    path: &Path,
    validated: Option<&Path>,
    threads: Option<usize>,
    silent: bool,
    external_bar: Option<ProgressBar>,
    progress: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    filter: &FilterConfig,
    shred: bool,
    shred_passes: usize,
    contents_only: bool,
    prune_empty: bool,
    impact: crate::parallelism::Impact,
) -> io::Result<()> {
    if let Some(count) = threads {
        let total = crate::parallelism::worker_count_for(Some(count), impact);
        // The streaming walker runs in the same pool as its bounded batches.
        let workers = total;
        let pool = crate::parallelism::deletion_pool(Some(workers), impact)
            .map_err(|err| io::Error::other(err.to_string()))?;
        return pool.install(|| {
            delete_directory_pool_inner(
                path,
                validated,
                silent,
                external_bar,
                progress,
                filter,
                shred,
                shred_passes,
                contents_only,
                prune_empty,
                impact,
            )
        });
    }
    delete_directory_pool_inner(
        path,
        validated,
        silent,
        external_bar,
        progress,
        filter,
        shred,
        shred_passes,
        contents_only,
        prune_empty,
        impact,
    )
}

#[cfg(test)]
pub fn delete_directory(path: &Path, threads: Option<usize>) -> io::Result<()> {
    delete_directory_inner(
        path,
        None,
        threads,
        false,
        None,
        None,
        &FilterConfig::default(),
        false,
        crate::shred::DEFAULT_SHRED_PASSES,
        false,
        false,
        crate::parallelism::Impact::Balanced,
    )
}

#[cfg(all(windows, test))]
#[test]
fn root_replaced_after_validation_is_left_alone() {
    let dir = std::env::temp_dir().join(format!("zap-root-swap-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("now")).unwrap();
    std::fs::write(dir.join("now").join("keep"), b"x").unwrap();
    let run = |validated: PathBuf| {
        delete_directory_inner(
            &dir.join("now"),
            Some(&validated),
            None,
            true,
            None,
            None,
            &FilterConfig::default(),
            false,
            crate::shred::DEFAULT_SHRED_PASSES,
            false,
            false,
            Default::default(),
        )
    };
    let real = std::fs::canonicalize(dir.join("now")).unwrap();
    let err = run(real.with_file_name("checked")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert!(dir.join("now").join("keep").exists());
    run(real).unwrap();
    assert!(!dir.join("now").exists());
    std::fs::remove_dir(&dir).unwrap();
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
        None,
        &FilterConfig {
            min_size: Some(1),
            ..Default::default()
        },
        |item| {
            queue.push(item);
            Ok(())
        },
        |path, err| panic!("{path:?}: {err}"),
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

#[cfg(test)]
mod feature_tests {
    use super::*;
    use std::fs;

    fn temp_fixture(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zap-{tag}-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn contents_only_deletes_children_and_keeps_root() {
        let root = temp_fixture("contents-only");
        fs::create_dir_all(root.join("sub").join("nested")).unwrap();
        fs::write(root.join("top.txt"), b"top").unwrap();
        fs::write(root.join("sub").join("mid.txt"), b"mid").unwrap();
        fs::write(root.join("sub").join("nested").join("leaf.txt"), b"leaf").unwrap();

        let outcome =
            delete_path_outcome(&root, DeleteOptions::default().contents_only().silent()).unwrap();
        assert_eq!(outcome, DeleteOutcome::Completed);
        assert!(root.exists(), "root directory must remain intact");
        assert!(
            fs::read_dir(&root).unwrap().next().is_none(),
            "all children of root must be removed"
        );
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn contents_only_with_filter_keeps_root_and_unmatched() {
        let root = temp_fixture("contents-only-filter");
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("a.log"), b"log").unwrap();
        fs::write(root.join("keep.txt"), b"keep").unwrap();
        fs::write(root.join("logs").join("b.log"), b"log2").unwrap();

        let filter = FilterConfig {
            includes: vec![crate::filter::compile_pattern("*.log").unwrap()],
            ..Default::default()
        };
        delete_path(
            &root,
            DeleteOptions::default()
                .contents_only()
                .with_filter(filter)
                .silent(),
        )
        .unwrap();

        assert!(root.exists(), "root directory must remain intact");
        assert!(!root.join("a.log").exists());
        assert!(!root.join("logs").join("b.log").exists());
        assert!(root.join("keep.txt").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn contents_only_skips_file_target() {
        let dir = temp_fixture("contents-only-file");
        let file = dir.join("single.txt");
        fs::write(&file, b"untouched").unwrap();

        let outcome =
            delete_path_outcome(&file, DeleteOptions::default().contents_only().silent()).unwrap();
        assert_eq!(outcome, DeleteOutcome::Skipped);
        assert!(file.exists(), "single file must not be deleted");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prune_empty_removes_emptied_subdirs_and_keeps_root_and_nonempty() {
        let root = temp_fixture("prune-empty");
        fs::create_dir_all(root.join("a").join("b")).unwrap();
        fs::create_dir_all(root.join("c")).unwrap();
        fs::create_dir_all(root.join("excluded_empty")).unwrap();
        fs::write(root.join("a").join("b").join("old.log"), b"log").unwrap();
        fs::write(root.join("c").join("old.log"), b"log").unwrap();
        fs::write(root.join("c").join("keep.txt"), b"keep").unwrap();

        let filter = FilterConfig {
            includes: vec![crate::filter::compile_pattern("*.log").unwrap()],
            excludes: vec![crate::filter::compile_pattern("excluded_empty").unwrap()],
            ..Default::default()
        };
        delete_path(
            &root,
            DeleteOptions::default()
                .with_filter(filter)
                .prune_empty()
                .silent(),
        )
        .unwrap();

        assert!(root.exists(), "root directory must not be removed");
        assert!(!root.join("a").exists(), "emptied ancestor must be pruned");
        assert!(root.join("c").exists(), "non-empty subdir must remain");
        assert!(root.join("c").join("keep.txt").exists());
        assert!(!root.join("c").join("old.log").exists());
        assert!(
            root.join("excluded_empty").exists(),
            "excluded empty dir must not be pruned"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn shred_passes_option_deletes_directory_and_file() {
        let root = temp_fixture("shred-passes");
        let nested = root.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("secret.bin"), b"sensitive payload").unwrap();

        delete_path(
            &root,
            DeleteOptions::default()
                .shred()
                .with_shred_passes(1)
                .silent(),
        )
        .unwrap();
        assert!(!root.exists());
    }
}
