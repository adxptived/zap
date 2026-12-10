#![cfg_attr(windows, windows_subsystem = "windows")]

use rayon::prelude::*;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use zap::journal::{self, JournalAction, PathOutcome};
use zap::settings::Language;
use zap::{batch, cli, delete, path_utils};

/// Internal flag used to distinguish the detached background worker
/// from the initial Explorer-launched process.
const WORKER_FLAG: &str = "--zapw-worker";
const BATCH_WRITTEN_FLAG: &str = "--zapw-batch-written";
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(25);
const WORKER_QUIET_POLLS: usize = 20; // 500 ms after Explorer stops adding paths
const WORKER_MAX_POLLS: usize = 120; // 3 s cap if Explorer keeps launching items

fn main() {
    // The short-lived Explorer launcher must not construct a Rayon pool.
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();

    // If --zapw-worker is present, we ARE the background worker -- do the real work.
    if raw_args.iter().any(|a| a == WORKER_FLAG) {
        let batch_already_written = raw_args.iter().any(|a| a == BATCH_WRITTEN_FLAG);
        let args: Vec<OsString> = raw_args.into_iter().filter(|a| a != WORKER_FLAG).collect();
        let args: Vec<OsString> = args
            .into_iter()
            .filter(|a| a != BATCH_WRITTEN_FLAG)
            .collect();
        worker_main(args, batch_already_written);
        return;
    }

    #[cfg(windows)]
    if let Some(kind) = parse_com_server_arg(&raw_args) {
        com_main(kind);
        return;
    }

    // One-shot handoff from the shell extension: already detached and single-
    // instance by design, so run worker_main directly without re-spawning (which
    // would either leak or delete the handoff file before the child reads it).
    if raw_args.iter().any(|a| a == "--consume-paths-file") {
        worker_main(raw_args, false);
        return;
    }

    // Otherwise we are the Explorer-launched process. For batched Explorer
    // invokes, write this path before spawning the leader worker; this prevents
    // the worker from deleting early paths before Explorer has launched all verbs.
    if try_start_batch_leader(&raw_args) {
        return;
    }

    let _ = relaunch_detached(&raw_args, false);
}

/// Spawn ourselves with --zapw-worker as a fully detached process.
/// The original process exits in < 10 ms -- Explorer is unblocked immediately.
fn relaunch_detached(args: &[OsString], batch_already_written: bool) -> bool {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => return false,
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(WORKER_FLAG);
    if batch_already_written {
        cmd.arg(BATCH_WRITTEN_FLAG);
    }
    cmd.args(args);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    cmd.spawn().is_ok()
}

fn try_start_batch_leader(raw_args: &[OsString]) -> bool {
    let action = match cli::parse_args(raw_args.iter().cloned()) {
        Ok(action) => action,
        Err(_) => return false,
    };
    let cli::CliAction::Run(options) = action else {
        return false;
    };
    if !options.batch {
        return false;
    }

    let scope = options.batch_scope("zapw");
    let paths_dir = batch::batch_paths_dir(&scope);
    let lock_file = batch::batch_lock_file(&scope);

    batch::cleanup_stale_batch(&paths_dir, &lock_file);
    if batch::write_batch_paths(&paths_dir, &options.paths).is_err() {
        return false;
    }

    match batch::try_acquire_lock(&lock_file) {
        Ok(lock) => {
            drop(lock);
            if relaunch_detached(raw_args, true) {
                true
            } else {
                let _ = fs::remove_file(lock_file);
                false
            }
        }
        Err(_) => true,
    }
}

/// The actual worker logic -- runs in a fully detached process.
fn worker_main(args: Vec<OsString>, batch_already_written: bool) {
    let action = match cli::parse_args(args) {
        Ok(action) => action,
        Err(_) => return,
    };

    let cli::CliAction::Run(mut options) = action else {
        return;
    };

    // Before the adjustments below: must match the launcher's scope.
    let scope = options.batch_scope("zapw");
    let mut batch_run = None;

    if options.batch {
        let run = if batch_already_written {
            collect_existing_batch_paths(&scope)
        } else {
            collect_batch_paths(&scope, &options.paths)
        };
        match run {
            Some(mut run) => {
                options.paths = std::mem::take(&mut run.paths);
                options.batch = false;
                batch_run = Some(run);
            }
            None => return, // follower -- another worker is the leader
        }
    }

    run_worker_with_batch(options, batch_run);
}

#[cfg(windows)]
fn parse_com_server_arg(args: &[OsString]) -> Option<zap::shell_verb::VerbKind> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == zap::shell_verb::COM_SERVER_FLAG {
            return iter
                .next()
                .and_then(|v| v.to_str())
                .and_then(zap::shell_verb::VerbKind::from_arg);
        }
    }
    None
}

#[cfg(windows)]
fn com_options(kind: zap::shell_verb::VerbKind, paths: Vec<PathBuf>) -> Option<cli::CliOptions> {
    use zap::shell_verb::VerbKind;
    let recycle = match kind {
        VerbKind::Delete => false,
        VerbKind::Recycle => true,
        VerbKind::Dialog => return None,
    };
    Some(cli::CliOptions {
        dry_run: false,
        needs_confirm: false,
        threads: None,
        impact: None,
        paths,
        batch: false,
        silent: true,
        filter: zap::filter::FilterConfig::default(),
        shred: false,
        only_empty: false,
        recycle,
        no_size_preview: true,
        no_journal: false,
        newer_than_spec: None,
        older_than_spec: None,
    })
}

#[cfg(windows)]
fn com_main(kind: zap::shell_verb::VerbKind) {
    let run_id = zap::trace::operation_id();
    zap::trace::stage(&run_id, "activation", &[("verb", kind.arg().to_owned())]);
    let paths = match zap::shell_verb::serve_once(kind, Duration::from_secs(60)) {
        Ok(paths) => paths,
        Err(error) => {
            zap::trace::stage(
                &run_id,
                "selection_rejected",
                &[("error", error.to_string())],
            );
            show_message_box(
                &format!("Zap не получил список выбранных объектов из Проводника.\n\n{error}\n\nОперация не запускалась. Откройте диагностику: %LOCALAPPDATA%\\zap\\diagnostics.log"),
                "Zap",
            );
            return;
        }
    };
    zap::trace::stage(
        &run_id,
        "selection_received",
        &[("count", paths.len().to_string())],
    );
    if paths.is_empty() {
        return;
    }
    if let Some(options) = com_options(kind, paths) {
        zap::trace::stage(&run_id, "worker_start", &[("mode", kind.arg().to_owned())]);
        run_worker(options);
        zap::trace::stage(&run_id, "worker_finish", &[]);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn run_worker(options: cli::CliOptions) {
    run_worker_with_batch(options, None);
}

fn run_worker_with_batch(mut options: cli::CliOptions, batch_run: Option<BatchRun>) {
    options.silent = true;

    // A windowless worker cannot show a confirmation prompt. Without an
    // explicit --yes the safest behavior is a silent dry-run no-op.
    if options.needs_confirm {
        options.dry_run = true;
    }

    let settings = zap::settings::Settings::load();
    if !settings.journal {
        options.no_journal = true;
    }
    if options.threads.is_none() {
        options.threads = settings.threads;
    }
    if options.impact.is_none() {
        options.impact = Some(settings.impact);
    }

    // Only the elected worker may create a Rayon pool, and only when needed.
    // The status store is deliberately created here, after batch leadership is
    // known, so followers never create duplicate status windows.
    let lang = settings.language.resolve();
    let ru = lang == Language::Russian;
    let status_mode = if options.recycle {
        zap::status::StatusMode::Recycle
    } else if options.shred {
        zap::status::StatusMode::Shred
    } else if options.dry_run {
        zap::status::StatusMode::Preview
    } else {
        zap::status::StatusMode::Delete
    };
    // Root-count progress is meaningful only for plain files. Directory and
    // recycle callbacks report descendant/shell work units, so exposing them
    // as a root count made the bar hit 100% while deletion was still running.
    let status_total = options
        .paths
        .iter()
        .all(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_file()))
        .then_some(options.paths.len() as u64);
    let status =
        (!options.dry_run && settings.status.enabled && std::env::var_os("ZAP_HEADLESS").is_none())
            .then(|| zap::status::StatusStore::new(status_mode, status_total));
    #[cfg(windows)]
    let status_thread = status
        .as_ref()
        .map(|store| zap::status::native::spawn(store.clone(), &settings));
    #[cfg(not(windows))]
    let status_thread: Option<std::thread::JoinHandle<()>> = None;
    if let Some(ref store) = status {
        let target_label = zap::status::summarize_targets(&options.paths, lang);
        let message = if ru {
            "Запуск операции"
        } else {
            "Starting operation"
        };
        store.update(|s| {
            s.target_label = target_label;
            s.message = message.to_owned();
        });
    }
    let mut failures = run_silent_delete_collect_with_status(&options, lang, status.as_ref());

    let mut total_roots = options.paths.len() as u64;
    if let Some(run) = batch_run {
        let (late_count, late_failures) =
            drain_late_batch_paths(&options, run, status.as_ref(), lang);
        total_roots = total_roots.saturating_add(late_count as u64);
        failures.extend(late_failures);
    }
    if let Some(ref store) = status {
        let cancelled = zap::stop::is_stop_requested();
        let first_err = failures.first().map(|(path, err)| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path.display().to_string());
            let line = err.lines().next().unwrap_or_default();
            format!("{name}: {}", zap::messages::localize(line, lang))
        });
        store.update(|s| {
            s.processed = total_roots;
            if s.total.is_some() {
                s.total = Some(total_roots);
            }
            s.failed = failures.len() as u64;
            s.succeeded = total_roots.saturating_sub(s.failed);
            s.cancelled = cancelled;
            s.message = if let Some(err_msg) = first_err {
                err_msg
            } else if cancelled {
                if ru {
                    "Операция остановлена"
                } else {
                    "Operation cancelled"
                }
                .to_owned()
            } else if ru {
                "Готово".to_owned()
            } else {
                "Completed".to_owned()
            };
        });
        store.finish();
    }
    // Keep the process alive until the native status window has displayed the
    // terminal result and closed itself. Dropping the handle used to let the
    // process exit immediately, killing the UI thread mid-paint.
    if let Some(handle) = status_thread {
        let _ = handle.join();
    }

    if settings.notify_failures
        && !settings.ignore_errors
        && !options.dry_run
        && !failures.is_empty()
    {
        notify_failures(
            &failures,
            settings.language.resolve(),
            options.recycle,
            total_roots,
        );
    }
}

/// Windowless runs have no other way to report errors: without this a
/// locked file made "Delete permanently" silently do nothing.
fn notify_failures(failures: &[(PathBuf, String)], lang: Language, recycle: bool, total: u64) {
    const SHOWN: usize = 2;
    let ru = lang == Language::Russian;
    let mut text = if ru {
        format!(
            "Не удалось {} ({}):\n\n",
            if recycle {
                "переместить в корзину"
            } else {
                "удалить"
            },
            failures.len()
        )
    } else {
        format!(
            "Zap could not {} {} item(s):\n\n",
            if recycle { "recycle" } else { "delete" },
            failures.len()
        )
    };
    let ok = total.saturating_sub(failures.len() as u64);
    if ok > 0 {
        text.insert_str(
            0,
            &if ru {
                format!(
                    "Выполнено: {ok} из {total}.
"
                )
            } else {
                format!(
                    "Completed: {ok} of {total}.
"
                )
            },
        );
    }
    for (path, err) in failures.iter().take(SHOWN) {
        // The first line of the error is enough; details are in the journal.
        let first_line = err.lines().next().unwrap_or_default();
        text.push_str(&format!(
            "• {}\n   {}\n",
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy(),
            zap::messages::localize(first_line, lang)
        ));
    }
    if failures.len() > SHOWN {
        let more = failures.len() - SHOWN;
        text.push_str(&if ru {
            format!("… и ещё {more}\n")
        } else {
            format!("… and {more} more\n")
        });
    }
    text.push_str(if ru {
        "\nЗакройте программы, использующие эти файлы, и повторите."
    } else {
        "\nClose programs that use these files, then try again."
    });
    show_message_box(&text, "Zap");
}

#[cfg(windows)]
fn show_message_box(text: &str, caption: &str) {
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    const MB_ICONWARNING: u32 = 0x30;
    const MB_SETFOREGROUND: u32 = 0x1_0000;
    const MB_TOPMOST: u32 = 0x4_0000;
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let (text, caption) = (wide(text), wide(caption));
    // SAFETY: both buffers are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

#[cfg(not(windows))]
fn show_message_box(text: &str, _caption: &str) {
    eprintln!("{text}");
}

/// Whether top-level paths should be deleted in parallel via `par_iter`.
/// Only when: all paths are non-directory files, more than one path, and
/// no explicit thread override. Directories already use internal Rayon
/// parallelism; parallelizing top-level directories would oversubscribe.
fn should_parallelize_top_level(options: &cli::CliOptions) -> bool {
    options.threads.is_none()
        && options.paths.len() > 1
        && options
            .paths
            .iter()
            .all(|path| fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()))
}

#[cfg(test)]
fn run_silent_delete(options: &cli::CliOptions) -> bool {
    run_silent_delete_collect_with_status(options, Language::English, None).is_empty()
}

/// Delete, journal, and return the failed paths with their errors.
fn run_silent_delete_collect_with_status(
    options: &cli::CliOptions,
    lang: Language,
    status: Option<&zap::status::StatusStore>,
) -> Vec<(PathBuf, String)> {
    let outcomes = run_silent_delete_outcomes(options, lang, status);
    record_journal(options, &outcomes);
    outcomes
        .into_iter()
        .filter_map(|(path, err)| err.map(|err| (path, err)))
        .collect()
}

/// Delete all paths, returning a per-path outcome (`None` = success) so the
/// operation journal can record exactly what happened. This is the only
/// deletion entry point in zapw — context-menu deletions were previously
/// the one surface that never journaled.
fn run_silent_delete_outcomes(
    options: &cli::CliOptions,
    lang: Language,
    status: Option<&zap::status::StatusStore>,
) -> Vec<PathOutcome> {
    let (base_processed, base_entries) = status
        .map(|store| {
            let snap = store.snapshot();
            (snap.processed, snap.entries_removed)
        })
        .unwrap_or((0, 0));

    // Recycle mode: one IFileOperation call for the whole batch — single
    // shell roundtrip and a single Explorer "Undo" entry.
    #[cfg(windows)]
    if options.recycle && !options.dry_run {
        let recycle_msg = if lang == Language::Russian {
            "Перемещение в корзину"
        } else {
            "Moving items to Recycle Bin"
        };
        let recycle_callback = |done: u64, total: u64| {
            if let Some(store) = status {
                store.update(|s| {
                    s.processed = base_processed.saturating_add(done);
                    s.entries_removed = base_entries.saturating_add(done);
                    s.total = Some(base_processed.saturating_add(total));
                    s.message = recycle_msg.to_owned();
                });
            }
        };
        let errors = delete::recycle_paths_validated_with_progress(
            &options.paths,
            false,
            status.map(|_| &recycle_callback as &(dyn Fn(u64, u64) + Sync)),
        );
        let error_index: std::collections::HashMap<&Path, String> = errors
            .iter()
            .map(|(path, err)| (path.as_path(), err.to_string()))
            .collect();
        return options
            .paths
            .iter()
            .map(|path| (path.clone(), error_index.get(path.as_path()).cloned()))
            .collect();
    }
    #[cfg(not(windows))]
    let _ = lang;

    if options.paths.len() >= 2
        && !options.dry_run
        && !options.recycle
        && !options.only_empty
        && options.filter.is_empty()
    {
        let impact = options.impact.unwrap_or_default();
        let run_mixed = |use_current_pool: bool| -> Vec<PathOutcome> {
            if !use_current_pool && options.paths.len() >= 64 {
                zap::parallelism::init_global_pool_for(impact);
            }
            let partition = delete::partition_roots_no_size(&options.paths);
            if !use_current_pool && options.paths.len() < 64 && !partition.dirs.is_empty() {
                zap::parallelism::init_global_pool_for(impact);
            }
            let file_callback = |done: u64| {
                if let Some(store) = status {
                    store.update(|s| {
                        s.processed = base_processed.saturating_add(done);
                        s.entries_removed = base_entries.saturating_add(done);
                    });
                }
            };
            let mut failures: std::collections::HashMap<PathBuf, String> =
                if partition.files.is_empty() {
                    std::collections::HashMap::new()
                } else {
                    delete::delete_partitioned_files_bulk_with_progress(
                        &partition.files,
                        options.shred,
                        false,
                        None,
                        impact,
                        status.map(|_| &file_callback as &(dyn Fn(u64) + Sync)),
                    )
                    .errors
                    .into_iter()
                    .collect()
                };
            for (path, err) in partition.failed {
                failures.insert(path, err);
            }
            let file_count = partition.files.len() as u64;
            let file_base = base_entries.saturating_add(file_count);
            if let Some(store) = status {
                store.update(|s| {
                    s.processed = base_processed.saturating_add(file_count);
                    s.entries_removed = file_base;
                });
            }
            if partition.dirs.len() >= 2 {
                let callback = |done: u64| {
                    if let Some(store) = status {
                        // TreeDeleter reports a cumulative count across the
                        // directory group, not a delta per callback.
                        store.update(|s| s.entries_removed = file_base.saturating_add(done));
                    }
                };
                let dir_failures = delete::delete_partitioned_dirs_bulk_with_progress(
                    &partition.dirs,
                    options.shred,
                    false,
                    impact,
                    status.map(|_| &callback as &(dyn Fn(u64) + Sync)),
                );
                for (dir, err) in dir_failures {
                    failures.insert(dir, err.to_string());
                }
            } else if let Some(dir) = partition.dirs.first() {
                if zap::stop::is_stop_requested() {
                    failures.insert(dir.clone(), "cancelled by user".to_owned());
                } else {
                    let mut opts = options.to_delete_options(true, false).silent();
                    if let Some(store) = status.cloned() {
                        opts = opts.with_progress(std::sync::Arc::new(move |done| {
                            store.update(|s| {
                                s.entries_removed = file_base.saturating_add(done);
                            });
                        }));
                    }
                    if let Err(err) = delete::delete_path(dir, opts) {
                        failures.insert(dir.clone(), err.to_string());
                    }
                }
            }
            options
                .paths
                .iter()
                .map(|path| (path.clone(), failures.get(path).cloned()))
                .collect()
        };

        let outcomes = if let Some(workers) = options.threads {
            match zap::parallelism::deletion_pool(Some(workers), impact) {
                Ok(pool) => pool.install(|| run_mixed(true)),
                Err(err) => {
                    return options
                        .paths
                        .iter()
                        .map(|path| (path.clone(), Some(err.to_string())))
                        .collect();
                }
            }
        } else {
            run_mixed(false)
        };
        if !outcomes.is_empty() {
            return outcomes;
        }
    }

    if !options.dry_run && !options.recycle {
        zap::parallelism::init_global_pool_for(options.impact.unwrap_or_default());
    }

    let prev_entries = std::sync::atomic::AtomicU64::new(base_entries);
    let delete_one = |path: &Path| -> PathOutcome {
        let result = if options.dry_run {
            delete::preview_path(path, &options.filter, false).map(|_| ())
        } else {
            // Build options via `to_delete_options` so recycle/shred/
            // only-empty/filters survive: constructing DeleteOptions
            // manually here used to drop them, which made the context-menu
            // "Move to Recycle Bin" entry delete permanently.
            let mut opts = options.to_delete_options(false, false).silent();
            let is_dir = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
            if is_dir {
                if let Some(store) = status.cloned() {
                    let dir_base = prev_entries.load(std::sync::atomic::Ordering::Relaxed);
                    opts = opts.with_progress(std::sync::Arc::new(move |done| {
                        store.update(|s| {
                            s.entries_removed = dir_base.saturating_add(done);
                        });
                    }));
                }
            }
            let res = delete::delete_path(path, opts);
            if let Some(store) = status {
                if is_dir {
                    let snap_entries = store.snapshot().entries_removed;
                    prev_entries.store(snap_entries, std::sync::atomic::Ordering::Relaxed);
                    store.update(|s| {
                        s.processed = s.processed.saturating_add(1);
                    });
                } else {
                    let total_entries = prev_entries
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                        .saturating_add(1);
                    store.update(|s| {
                        s.processed = s.processed.saturating_add(1);
                        s.entries_removed = total_entries;
                    });
                }
            }
            res
        };
        (path.to_path_buf(), result.err().map(|err| err.to_string()))
    };

    if !should_parallelize_top_level(options) {
        return options.paths.iter().map(|p| delete_one(p)).collect();
    }

    options.paths.par_iter().map(|p| delete_one(p)).collect()
}

/// Mirror of the CLI journaling: best-effort, skipped for dry runs and when
/// disabled by flag or environment.
fn record_journal(options: &cli::CliOptions, outcomes: &[PathOutcome]) {
    if options.dry_run || options.no_journal || journal::is_disabled_by_env() {
        return;
    }
    let action = if options.recycle {
        JournalAction::Recycle
    } else if options.shred {
        JournalAction::Shred
    } else {
        JournalAction::Delete
    };
    let _ = if outcomes.len() >= 64 {
        journal::record_compact(action, outcomes)
    } else {
        journal::record(action, outcomes)
    };
}

struct BatchRun {
    paths: Vec<PathBuf>,
    paths_dir: PathBuf,
    lock_file: PathBuf,
    /// Active lock handle. The leader keeps this alive for the lifetime
    /// of deletion to prevent `cleanup_stale_batch` from clearing state
    /// from underneath a long-running batch. The file mtime is refreshed
    /// by `touch_lock` in the drain loop.
    lock: Option<File>,
    /// The scope no longer belongs to this run (never owned, or already
    /// released): the lock file and directory may be a new leader's now
    /// and must not be touched.
    released: bool,
}

/// Returns `Some(run)` for the leader, `None` for followers.
/// The lock handle must be kept alive until deletion is complete.
fn collect_batch_paths(scope: &str, paths: &[PathBuf]) -> Option<BatchRun> {
    let paths_dir = batch::batch_paths_dir(scope);
    let lock_file = batch::batch_lock_file(scope);

    batch::cleanup_stale_batch(&paths_dir, &lock_file);
    if batch::write_batch_paths(&paths_dir, paths).is_err() {
        // Fallback: can't write to batch dir, just delete our own paths
        return Some(BatchRun {
            paths: paths.to_vec(),
            paths_dir,
            lock_file,
            lock: None,
            released: true,
        });
    }

    match batch::try_acquire_lock(&lock_file) {
        Ok(lock) => {
            wait_for_batch_quiet_fast(&paths_dir);
            let mut collected = batch::read_batch_paths(&paths_dir);
            path_utils::dedup_paths(&mut collected);
            Some(BatchRun {
                paths: collected,
                paths_dir,
                lock_file,
                lock: Some(lock),
                released: false,
            })
        }
        Err(_) => None,
    }
}

/// Called by the detached worker (--zapw-batch-written path). The worker
/// adopts the lock that was created by the short-lived Explorer process,
/// refreshing the PID and mtime so `cleanup_stale_batch` doesn't kill an
/// active batch.
fn collect_existing_batch_paths(scope: &str) -> Option<BatchRun> {
    let paths_dir = batch::batch_paths_dir(scope);
    let lock_file = batch::batch_lock_file(scope);

    wait_for_batch_quiet_fast(&paths_dir);
    let mut collected = batch::read_batch_paths(&paths_dir);
    path_utils::dedup_paths(&mut collected);
    if collected.is_empty() {
        // An older leader already claimed the launcher's paths. Release the
        // lock the launcher created — left behind, it would make every
        // launch in the next 30 s hand its paths to nobody.
        let mut rest = batch::release_and_collect(&paths_dir, &lock_file, None);
        path_utils::dedup_paths(&mut rest);
        return (!rest.is_empty()).then_some(BatchRun {
            paths: rest,
            paths_dir,
            lock_file,
            lock: None,
            released: true,
        });
    }

    let lock = batch::refresh_lock_owner(&lock_file).ok();

    Some(BatchRun {
        paths: collected,
        paths_dir,
        lock_file,
        lock,
        released: false,
    })
}

fn drain_late_batch_paths(
    options: &cli::CliOptions,
    mut run: BatchRun,
    status: Option<&zap::status::StatusStore>,
    lang: Language,
) -> (usize, Vec<(PathBuf, String)>) {
    let mut all_paths = options.paths.clone();
    let mut processed: HashSet<PathBuf> = options.paths.iter().cloned().collect();
    let mut late_count = 0usize;
    let mut failures = Vec::new();

    while !run.released {
        let mut pending = {
            if let Some(lock) = run.lock.as_mut() {
                batch::touch_lock(lock);
            }
            wait_for_batch_quiet_fast(&run.paths_dir);
            batch::read_batch_paths(&run.paths_dir)
        };
        if pending.is_empty() {
            // Quiet: hand the scope over. Paths committed before the lock
            // disappears are still ours; later launches lead themselves.
            pending = batch::release_and_collect(&run.paths_dir, &run.lock_file, run.lock.take());
            run.released = true;
        }
        path_utils::dedup_paths(&mut pending);
        pending.retain(|path| processed.insert(path.clone()));
        if pending.is_empty() {
            continue;
        }

        late_count = late_count.saturating_add(pending.len());
        all_paths.extend(pending.iter().cloned());
        if let Some(store) = status {
            let target_label = zap::status::summarize_targets(&all_paths, lang);
            let all_files = all_paths
                .iter()
                .all(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_file()));
            let new_total = all_files.then_some(all_paths.len() as u64);
            store.update(|s| {
                s.target_label = target_label;
                if s.total.is_some() {
                    s.total = new_total;
                }
            });
        }

        let mut late_options = options.clone();
        late_options.paths = pending;
        late_options.batch = false;
        failures.extend(run_silent_delete_collect_with_status(
            &late_options,
            lang,
            status,
        ));
    }
    (late_count, failures)
}

fn wait_for_batch_quiet_fast(paths_dir: &Path) {
    let mut last_state = batch::batch_state(paths_dir);
    let mut quiet_polls = 0;

    for _ in 0..WORKER_MAX_POLLS {
        thread::sleep(WORKER_POLL_INTERVAL);
        let current_state = batch::batch_state(paths_dir);
        if current_state == last_state {
            quiet_polls += 1;
            if quiet_polls >= WORKER_QUIET_POLLS {
                break;
            }
        } else {
            quiet_polls = 0;
            last_state = current_state;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zap::filter::FilterConfig;

    fn test_options(paths: Vec<PathBuf>) -> cli::CliOptions {
        cli::CliOptions {
            dry_run: false,
            needs_confirm: false,
            threads: None,
            impact: Some(zap::parallelism::Impact::Balanced),
            paths,
            batch: false,
            silent: true,
            filter: FilterConfig::default(),
            shred: false,
            only_empty: false,
            recycle: false,
            no_size_preview: false,
            no_journal: true,
            newer_than_spec: None,
            older_than_spec: None,
        }
    }

    #[test]
    fn test_batch_wait_constants_keep_context_menu_latency_low() {
        assert_eq!(WORKER_POLL_INTERVAL, Duration::from_millis(25));
        assert_eq!(WORKER_QUIET_POLLS, 20);
        assert!(WORKER_POLL_INTERVAL * WORKER_QUIET_POLLS as u32 <= Duration::from_millis(500));
        assert!(WORKER_POLL_INTERVAL * WORKER_MAX_POLLS as u32 <= Duration::from_secs(3));
    }

    #[test]
    fn test_should_parallelize_top_level_only_for_multiple_files_without_thread_override() {
        let root = std::env::temp_dir().join(format!(
            "zapw-classify-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let first_file = root.join("first.txt");
        let second_file = root.join("second.txt");
        let dir = root.join("dir");
        fs::write(&first_file, b"first").unwrap();
        fs::write(&second_file, b"second").unwrap();
        fs::create_dir(&dir).unwrap();

        let mut file_options = test_options(vec![first_file.clone(), second_file.clone()]);
        assert!(should_parallelize_top_level(&file_options));

        let mixed_options = test_options(vec![first_file, dir]);
        assert!(!should_parallelize_top_level(&mixed_options));

        file_options.threads = Some(2);
        assert!(!should_parallelize_top_level(&file_options));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_run_silent_delete_honors_filters() {
        let root = std::env::temp_dir().join(format!(
            "zapw-filter-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("keep.txt"), b"keep").unwrap();
        fs::write(root.join("drop.log"), b"drop").unwrap();

        let mut options = test_options(vec![root.clone()]);
        options.filter = FilterConfig {
            includes: vec![glob::Pattern::new("*.log").unwrap()],
            ..FilterConfig::default()
        };
        // Keeping filtered-out files is the point, not a failure.
        assert!(run_silent_delete(&options));

        // Regression: zapw used to drop the filter (and recycle/shred flags)
        // by building DeleteOptions manually instead of via to_delete_options.
        assert!(
            root.join("keep.txt").exists(),
            "filtered-out file must survive"
        );
        assert!(!root.join("drop.log").exists(), "matching file is deleted");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_run_silent_delete_handles_multiple_top_level_files() {
        let root = std::env::temp_dir().join(format!(
            "zapw-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();

        assert!(run_silent_delete(&test_options(vec![
            first.clone(),
            second.clone()
        ])));
        assert!(!first.exists());
        assert!(!second.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_drain_late_batch_paths_processes_pending_without_lock_handle() {
        let root = std::env::temp_dir().join(format!(
            "zapw-drain-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths_dir = root.join("paths");
        let lock_file = root.join("lock");
        fs::create_dir_all(&paths_dir).unwrap();
        File::create(&lock_file).unwrap();

        let initial = root.join("initial.txt");
        let late = root.join("late.txt");
        fs::write(&initial, b"initial").unwrap();
        fs::write(&late, b"late").unwrap();
        batch::write_batch_paths(&paths_dir, &[initial.clone(), late.clone()]).unwrap();

        let options = test_options(vec![initial.clone()]);
        let (late_count, late_failures) = drain_late_batch_paths(
            &options,
            BatchRun {
                paths: Vec::new(),
                paths_dir: paths_dir.clone(),
                lock_file: lock_file.clone(),
                lock: None,
                released: false,
            },
            None,
            Language::English,
        );
        assert_eq!(late_count, 1);
        assert!(late_failures.is_empty());

        assert!(initial.exists());
        assert!(!late.exists());
        assert!(!paths_dir.exists());
        assert!(!lock_file.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn com_options_for_kind() {
        use zap::shell_verb::VerbKind;
        let sample = vec![PathBuf::from("a.txt")];

        let del = com_options(VerbKind::Delete, sample.clone()).expect("delete options");
        assert!(!del.recycle);
        assert!(!del.needs_confirm);
        assert!(!del.batch);
        assert!(del.silent);
        assert_eq!(del.paths, sample);

        let rec = com_options(VerbKind::Recycle, sample.clone()).expect("recycle options");
        assert!(rec.recycle);
        assert!(!rec.needs_confirm);
        assert!(!rec.batch);
        assert!(rec.silent);

        assert!(com_options(VerbKind::Dialog, sample).is_none());
    }
}
