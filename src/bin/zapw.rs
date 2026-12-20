#![cfg_attr(windows, windows_subsystem = "windows")]

use rayon::prelude::*;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use zap::failure_report::{FailureReport, Method, RetryIdentities};
use zap::journal::{self, JournalAction, PathOutcome};
use zap::messages::is_cancelled as cancelled_outcome;
use zap::settings::Language;
use zap::{batch, cli, delete};

/// Internal flag used to distinguish the detached background worker
/// from the initial Explorer-launched process.
const WORKER_FLAG: &str = "--zapw-worker";
const BATCH_WRITTEN_FLAG: &str = "--zapw-batch-written";
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(25);
const WORKER_QUIET_POLLS: usize = 20; // 500 ms after Explorer stops adding paths
const WORKER_MAX_POLLS: usize = 120; // 3 s cap if Explorer keeps launching items

#[derive(Default)]
struct LauncherArgs {
    args: Vec<OsString>,
    is_worker: bool,
    invalid: bool,
    consume_paths_file: bool,
    #[cfg(windows)]
    com_kind: Option<zap::shell_verb::VerbKind>,
}

fn scan_launcher_args(raw_args: impl IntoIterator<Item = OsString>) -> LauncherArgs {
    let mut result = LauncherArgs::default();
    let mut raw_args = raw_args.into_iter();
    while let Some(arg) = raw_args.next() {
        match arg.to_str() {
            Some("--" | "--help" | "-h" | "--version" | "-V" | "--journal") => {
                result.args.push(arg);
                result.args.extend(raw_args);
                break;
            }
            Some(WORKER_FLAG) => result.is_worker = true,
            Some(BATCH_WRITTEN_FLAG | "--batch-written") => result.invalid = true,
            #[cfg(windows)]
            Some(zap::shell_verb::COM_SERVER_FLAG) => {
                result.invalid |= result.com_kind.is_some();
                let kind = raw_args.next();
                result.com_kind = kind
                    .as_deref()
                    .and_then(|v| v.to_str())
                    .and_then(zap::shell_verb::VerbKind::from_arg);
                result.args.push(arg);
                result.args.extend(kind);
                result.invalid |= result.com_kind.is_none();
            }
            Some(flag) if cli::flag_requires_value(flag) => {
                result.consume_paths_file |= flag == "--consume-paths-file";
                result.args.push(arg);
                result.args.extend(raw_args.next());
            }
            _ => result.args.push(arg),
        }
    }
    #[cfg(windows)]
    if let Some(kind) = result.com_kind {
        result.invalid |= result.is_worker
            || kind == zap::shell_verb::VerbKind::Dialog
            || !(result.args.len() == 2
                || (result.args.len() == 3
                    && result.args[2]
                        .to_str()
                        .is_some_and(|v| v.eq_ignore_ascii_case("-Embedding"))));
    }
    result
}

fn main() {
    // The short-lived Explorer launcher must not construct a Rayon pool.
    let Ok(raw) = batch::checked_arguments(std::env::args_os().skip(1)) else {
        worker_notice(zap::failure_report::Notice::request_error);
        std::process::exit(1);
    };
    let launch = scan_launcher_args(raw);

    if launch.invalid {
        worker_notice(zap::failure_report::Notice::request_error);
        std::process::exit(1);
    }
    if launch.is_worker {
        if !worker_main(launch.args) {
            std::process::exit(1);
        }
        return;
    }

    #[cfg(windows)]
    if let Some(kind) = launch.com_kind {
        if !com_main(kind) {
            std::process::exit(1);
        }
        return;
    }

    // A one-shot handoff is already detached and single-instance by design.
    // Do not re-spawn: that could consume the file before the child reads it.
    if launch.consume_paths_file {
        if !worker_main(launch.args) {
            std::process::exit(1);
        }
        return;
    }

    // Publish only from the detached worker that will own the group lock.
    if !relaunch_detached(&launch.args) {
        worker_notice(zap::failure_report::Notice::launch_error);
        std::process::exit(1);
    }
}

/// Spawn ourselves with --zapw-worker as a fully detached process.
/// The original process exits in < 10 ms -- Explorer is unblocked immediately.
fn relaunch_detached(args: &[OsString]) -> bool {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => return false,
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(WORKER_FLAG);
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

/// The actual worker logic -- runs in a fully detached process.
fn worker_main(args: Vec<OsString>) -> bool {
    let preview_only = args
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--dry-run");
    let action = match cli::parse_args(args) {
        Ok(action) => action,
        Err(_) => {
            if !preview_only {
                worker_notice(zap::failure_report::Notice::request_error);
            }
            return false;
        }
    };
    let cli::CliAction::Run(mut options) = action else {
        return true;
    };
    if options.batch {
        let scope = options.batch_scope("zapw");
        match collect_batch_paths(&scope, &options.paths) {
            Ok(None) => return true, // follower
            Ok(Some(paths)) if !paths.is_empty() => {
                options.paths = paths;
                options.batch = false;
            }
            _ => {
                if !preview_only {
                    worker_notice(zap::failure_report::Notice::request_error);
                }
                return false;
            }
        }
    }
    run_worker(options)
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
fn com_main(kind: zap::shell_verb::VerbKind) -> bool {
    let run_id = zap::trace::operation_id();
    zap::trace::stage(&run_id, "activation", &[("verb", kind.arg().to_owned())]);
    let paths = match zap::shell_verb::serve_once(kind, Duration::from_secs(60)) {
        Ok(paths) => paths,
        Err(error) => {
            zap::trace::stage(
                &run_id,
                "selection_rejected",
                &[("kind", format!("{:?}", error.kind()))],
            );
            worker_notice(zap::failure_report::Notice::selection_error);
            return false;
        }
    };
    zap::trace::stage(
        &run_id,
        "selection_received",
        &[("count", paths.len().to_string())],
    );
    if paths.is_empty() {
        worker_notice(zap::failure_report::Notice::selection_error);
        return false;
    }
    if let Some(options) = com_options(kind, paths) {
        zap::trace::stage(&run_id, "worker_start", &[("mode", kind.arg().to_owned())]);
        let success = run_worker(options);
        zap::trace::stage(&run_id, "worker_finish", &[]);
        success
    } else {
        false
    }
}

fn run_worker(mut options: cli::CliOptions) -> bool {
    let mut seen = std::collections::HashSet::new();
    options
        .paths
        .retain(|p| seen.insert(p.as_os_str().to_owned()));
    drop(seen);
    if batch::validate_input(&options.paths).is_err()
        || zap::path_utils::reject_overlapping_roots(&options.paths).is_err()
    {
        worker_notice(zap::failure_report::Notice::request_error);
        return false;
    }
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
    let status_mode = if options.dry_run {
        zap::status::StatusMode::Preview
    } else if options.recycle {
        zap::status::StatusMode::Recycle
    } else if options.shred {
        zap::status::StatusMode::Shred
    } else {
        zap::status::StatusMode::Delete
    };
    // Implicit no-confirmation fallback remains silent. An explicit preview
    // has a real progress state and must never be labelled "deleting".
    let status = (!options.needs_confirm
        && settings.status.enabled
        && std::env::var_os("ZAP_HEADLESS").is_none())
    .then(|| {
        // Never probe the selection before launching the HUD. Preview counts
        // roots, recycle supplies shell units, and bulk deletion classifies
        // roots below before it can report a meaningful total.
        let total = options.dry_run.then_some(options.paths.len() as u64);
        let store = zap::status::StatusStore::new(status_mode, total);
        store.update(|s| {
            s.target_label = zap::status::summarize_targets(&options.paths, lang);
            s.message = if ru {
                "Запуск операции"
            } else {
                "Starting operation"
            }
            .into();
        });
        store
    });
    #[cfg(windows)]
    let status_thread = status.as_ref().map(|store| {
        let (handle, shown) = zap::status::spawn_hud(store.clone(), &settings);
        // Give the viewer a head start before bulk I/O competes with loading
        // zapg and the graphics driver. A failed viewer disconnects immediately.
        if !options.dry_run
            && (options.paths.len() > 1
                || options
                    .paths
                    .first()
                    .is_some_and(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())))
        {
            let _ = shown.recv_timeout(Duration::from_secs(2));
        }
        handle
    });
    #[cfg(not(windows))]
    let status_thread: Option<std::thread::JoinHandle<bool>> = None;
    let notify = report_allowed(
        &options,
        &settings,
        std::env::var_os("ZAP_HEADLESS").is_some(),
    );
    let mut observation = Observation::begin(&options, notify);
    let failures =
        run_silent_delete_collect_with_status(&options, lang, status.as_ref(), &mut observation);
    let total_roots = options.paths.len() as u64;
    let success = failures.is_empty();
    let show_report = notify && failures.iter().any(|(_, e)| !cancelled_outcome(e));
    if let Some(ref store) = status {
        let cancelled =
            zap::stop::is_stop_requested() || failures.iter().any(|(_, e)| cancelled_outcome(e));
        let first_err = failures
            .iter()
            .find(|(_, e)| !cancelled_outcome(e))
            .map(|(path, err)| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| path.display().to_string());
                let line = err.lines().next().unwrap_or_default();
                format!("{name}: {}", zap::messages::localize(line, lang))
            });
        store.update(|s| {
            let reported = s
                .succeeded
                .saturating_add(s.failed)
                .saturating_add(s.skipped);
            s.not_started = total_roots.saturating_sub(reported);
            s.cancelled = cancelled || s.not_started > 0;
            // Shell progress callbacks may count descendants. Show consistent
            // root units on completion; never fill in skipped roots as success.
            s.processed = s.succeeded.saturating_add(s.failed);
            s.total = Some(total_roots);
            s.message = if let Some(err_msg) = first_err {
                err_msg
            } else if cancelled {
                if ru {
                    "Операция остановлена"
                } else {
                    "Operation cancelled"
                }
                .to_owned()
            } else if options.dry_run {
                if ru {
                    "Проверено. Ничего не удалено."
                } else {
                    "Checked. No files were deleted."
                }
                .to_owned()
            } else if ru {
                "Готово".to_owned()
            } else {
                "Completed".to_owned()
            };
        });
    }
    let report = show_report
        .then(|| observation.finish(&options, total_roots, failures))
        .flatten()
        .map(std::sync::Arc::new);
    if let Some(store) = &status {
        store.update(|s| {
            s.report = report.clone();
            s.finished = true;
            s.finished_at = Some(std::time::Instant::now());
        });
    }

    // A report can be larger than the pipe buffer. A stalled viewer must not
    // keep a completed worker alive indefinitely.
    if let Some(handle) = status_thread {
        if report.is_some() {
            let start = std::time::Instant::now();
            while !handle.is_finished() && start.elapsed() < Duration::from_secs(8) {
                thread::sleep(Duration::from_millis(10));
            }
            if !handle.is_finished() {
                zap::failure_report::diagnostics("viewer_ack_pending", 1);
                return success;
            }
        }
        if handle.join().unwrap_or(false) {
            return success;
        }
    }
    if let Some(report) = report {
        notify_failures(&report, lang);
    }
    success
}

fn record_root_outcomes(store: &zap::status::StatusStore, outcomes: &[PathOutcome]) {
    let mut ok = 0;
    let mut errors = 0;
    let mut skipped = 0;
    for (_, error) in outcomes {
        use journal::OperationOutcome;
        match OperationOutcome::classify(error.as_deref()) {
            OperationOutcome::Completed => ok += 1,
            OperationOutcome::Skipped | OperationOutcome::Cancelled => skipped += 1,
            OperationOutcome::Failed => errors += 1,
        }
    }
    store.update(|s| {
        s.succeeded = s.succeeded.saturating_add(ok);
        s.failed = s.failed.saturating_add(errors);
        s.skipped = s.skipped.saturating_add(skipped);
    });
}

/// A regular failure result is shown in the same interactive GUI as zapg.
/// A broken or unavailable viewer never triggers a second UI or fallback action.
fn report_allowed(
    options: &cli::CliOptions,
    settings: &zap::settings::Settings,
    headless: bool,
) -> bool {
    !headless
        && !options.dry_run
        && !options.needs_confirm
        && settings.notify_failures
        && !settings.ignore_errors
}
#[derive(Default)]
struct Observation {
    completed: u64,
    identities: Option<RetryIdentities>,
}
impl Observation {
    fn begin(options: &cli::CliOptions, enabled: bool) -> Self {
        let eligible = enabled
            && !options.dry_run
            && !options.needs_confirm
            && !options.only_empty
            && options.filter.is_empty()
            && options.newer_than_spec.is_none()
            && options.older_than_spec.is_none()
            && !(options.recycle && options.shred);
        Self {
            completed: 0,
            identities: eligible.then(RetryIdentities::default),
        }
    }
    fn finish(
        self,
        options: &cli::CliOptions,
        total: u64,
        rows: Vec<(PathBuf, String)>,
    ) -> Option<FailureReport> {
        let error_count = rows.iter().filter(|(_, e)| !cancelled_outcome(e)).count();
        if error_count == 0 {
            return None;
        }
        let errors = rows.into_iter().filter(|(_, e)| !cancelled_outcome(e));
        let method = if options.recycle {
            Method::Recycle
        } else if options.shred {
            Method::Shred
        } else {
            Method::Delete
        };
        // Only explicit terminal success counts. A missing callback is skipped.
        let skipped = total.saturating_sub(self.completed.saturating_add(error_count as u64));
        let mut report = FailureReport::from_failures(method, self.completed, skipped, errors);
        report.no_journal = options.no_journal || journal::is_disabled_by_env();
        report.threads = options.threads;
        report.impact = options.impact.unwrap_or_default();
        if let Some(ids) = self.identities {
            report = report.with_identities(ids);
        }
        Some(report)
    }
}

fn notify_failures(report: &FailureReport, lang: Language) {
    if zap::failure_report::send_report(report).is_err() {
        // Never emit a path or raw OS error to diagnostics. The viewer did not
        // start, so do not silently switch to another UI or try another method.
        zap::failure_report::diagnostics("report_unavailable", report.failed_count() as usize);
        eprintln!("{}", emergency_message(report, lang));
    }
}
fn worker_notice(factory: fn(Language) -> zap::failure_report::Notice) {
    if std::env::var_os("ZAP_HEADLESS").is_some() {
        return;
    }
    let settings = zap::settings::Settings::load();
    // Selection and launch errors are not ordinary deletion notifications.
    let notice = factory(settings.language.resolve());
    if zap::failure_report::send_notice(&notice).is_err() {
        zap::failure_report::diagnostics("notice_unavailable", 1);
        eprintln!("Zap: {}. {} {}", notice.title, notice.message, notice.hint);
    }
}

fn emergency_message(report: &FailureReport, lang: Language) -> String {
    use std::fmt::Write as _;
    let mut text = if lang == Language::Russian {
        format!("{}: выполнено {} из {}.\nОшибки: {}. Пропущено: {}.\n\nНе удалось открыть подробный отчёт Zap.",report.method.title(lang),report.succeeded,report.total,report.failed_count(),report.skipped)
    } else {
        format!("{}: completed {} of {}.\nFailed: {}. Skipped: {}.\n\nZap could not open its detailed report.",report.method.title(lang),report.succeeded,report.total,report.failed_count(),report.skipped)
    };
    for (reason, n) in report.groups() {
        let _ = write!(
            text,
            "\n\n{}: {}. {}",
            reason.title(lang),
            n,
            reason.hint(lang)
        );
    }
    text.push_str(if lang == Language::Russian {
        "\n\nПроверьте установку zapg.exe. Повтор не запускался."
    } else {
        "\n\nCheck your zapg.exe installation. No retry was started."
    });
    text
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
    run_silent_delete_collect_with_status(
        options,
        Language::English,
        None,
        &mut Observation::default(),
    )
    .is_empty()
}

/// Delete, journal, and return the failed paths with their errors.
fn run_silent_delete_collect_with_status(
    options: &cli::CliOptions,
    lang: Language,
    status: Option<&zap::status::StatusStore>,
    observation: &mut Observation,
) -> Vec<(PathBuf, String)> {
    if let Some(ids) = observation.identities.as_mut() {
        ids.capture(&options.paths);
    }
    let outcomes = run_silent_delete_outcomes(options, lang, status);
    observation.completed = observation
        .completed
        .saturating_add(outcomes.iter().filter(|(_, error)| error.is_none()).count() as u64);
    if let Some(store) = status {
        record_root_outcomes(store, &outcomes);
    }
    record_journal(options, &outcomes);
    outcomes
        .into_iter()
        .filter_map(|(path, err)| {
            err.filter(|msg| msg != journal::SKIPPED)
                .map(|err| (path, err))
        })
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
            if let Some(store) = status {
                if partition.files.len() == options.paths.len() {
                    store.update(|s| s.total = Some(options.paths.len() as u64));
                }
            }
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
            // Keep rejected/cancelled files out of the removed-entry counter.
            let file_count = partition
                .files
                .iter()
                .filter(|file| !failures.contains_key(&file.path))
                .count() as u64;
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
        if zap::stop::is_stop_requested() {
            return (path.to_path_buf(), Some("cancelled by user".to_owned()));
        }
        let result = if options.dry_run {
            let result = if options.only_empty {
                delete::preview_only_empty(path, false).map(|_| ())
            } else {
                delete::preview_path(path, &options.filter, false).map(|_| ())
            };
            if let Some(store) = status {
                store.update(|s| s.processed = s.processed.saturating_add(1));
            }
            result.map(|_| delete::DeleteOutcome::Completed)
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
            let res = delete::delete_path_outcome(path, opts);
            if let Some(store) = status {
                if is_dir {
                    let snap_entries = store.snapshot().entries_removed;
                    prev_entries.store(snap_entries, std::sync::atomic::Ordering::Relaxed);
                    store.update(|s| {
                        s.processed = s.processed.saturating_add(1);
                    });
                } else {
                    let removed = u64::from(matches!(res, Ok(delete::DeleteOutcome::Completed)));
                    let total_entries = prev_entries
                        .fetch_add(removed, std::sync::atomic::Ordering::Relaxed)
                        .saturating_add(removed);
                    store.update(|s| {
                        s.processed = s.processed.saturating_add(1);
                        s.entries_removed = s.entries_removed.max(total_entries);
                    });
                }
            }
            res
        };
        (
            path.to_path_buf(),
            match result {
                Ok(delete::DeleteOutcome::Completed) => None,
                Ok(delete::DeleteOutcome::Skipped) => Some(journal::SKIPPED.into()),
                Err(err) => Some(err.to_string()),
            },
        )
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

/// Keep the leader lock until all currently published records have been
/// claimed and validated. New invocations after release form their own
/// independently checked queue, never an unbounded extension of this job.
fn collect_batch_paths(scope: &str, own: &[PathBuf]) -> std::io::Result<Option<Vec<PathBuf>>> {
    let dir = batch::batch_paths_dir(scope);
    let lock_file = batch::batch_lock_file(scope);
    let Some(lock) = batch::publish_group(&dir, &lock_file, own)? else {
        return Ok(None);
    };
    wait_for_batch_quiet_fast(&dir);
    batch::finish_group(&dir, &lock_file, Some(lock)).map(Some)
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
    fn reject_legacy_batch_ownership() {
        for flag in [BATCH_WRITTEN_FLAG, "--batch-written"] {
            assert!(scan_launcher_args([flag.into()]).invalid);
            assert!(!scan_launcher_args(["--".into(), flag.into()]).invalid);
        }
    }

    #[cfg(windows)]
    #[test]
    fn com_server_only_accepts_a_single_verb_and_optional_embedding() {
        let invalid =
            |args: &str| scan_launcher_args(args.split_whitespace().map(OsString::from)).invalid;
        assert!(!invalid("--com-server delete -Embedding"));
        assert!(invalid("--com-server delete --dry-run"));
        assert!(invalid("--zapw-worker --com-server recycle"));
        assert!(invalid("--com-server delete --com-server recycle"));
        assert!(invalid("--com-server dialog"));
    }

    #[test]
    fn notices_honor_headless_preview_and_the_saved_switches() {
        let mut options = test_options(vec!["test".into()]);
        let mut settings = zap::settings::Settings::default();
        assert!(report_allowed(&options, &settings, false));
        assert!(!report_allowed(&options, &settings, true));
        options.dry_run = true;
        assert!(!report_allowed(&options, &settings, false));
        options.dry_run = false;
        options.needs_confirm = true;
        assert!(!report_allowed(&options, &settings, false));
        options.needs_confirm = false;
        settings.notify_failures = false;
        assert!(!report_allowed(&options, &settings, false));
        settings.notify_failures = true;
        settings.ignore_errors = true;
        assert!(!report_allowed(&options, &settings, false));
    }
    #[test]
    fn missing_callbacks_and_cancellation_never_become_completed_or_retryable() {
        let opts = test_options(vec!["test".into()]);
        let observed = Observation {
            completed: 41,
            identities: None,
        };
        let mut rows: Vec<_> = (0..36)
            .map(|i| {
                (
                    PathBuf::from(format!("test-{i}.tmp")),
                    "File in use (os error 32)".to_owned(),
                )
            })
            .collect();
        rows.push(("skipped".into(), "shred cancelled".into()));
        let result = observed.finish(&opts, 79, rows).unwrap();
        assert_eq!(
            (
                result.total,
                result.succeeded,
                result.entries.len(),
                result.skipped
            ),
            (79, 41, 36, 2)
        );
        assert_eq!(result.retry_candidates(), 0);
        assert!(Observation::default()
            .finish(&opts, 1, vec![("x".into(), "cancelled by user".into())])
            .is_none());
    }
    #[test]
    fn filtered_and_only_empty_failures_are_read_only_and_cannot_expand() {
        let mut opts = test_options(Vec::new());
        assert!(Observation::begin(&opts, true).identities.is_some());
        assert!(Observation::begin(&opts, false).identities.is_none());
        opts.only_empty = true;
        assert!(Observation::begin(&opts, true).identities.is_none());
        opts.only_empty = false;
        opts.filter
            .includes
            .push(glob::Pattern::new("*.tmp").unwrap());
        assert!(Observation::begin(&opts, true).identities.is_none());
        opts.filter = FilterConfig::default();
        opts.newer_than_spec = Some("1d".into());
        assert!(Observation::begin(&opts, true).identities.is_none());
    }
    #[test]
    fn worker_preserves_method_impact_threads_and_journal_on_handoff() {
        for method in [Method::Recycle, Method::Shred, Method::Delete] {
            let mut opts = test_options(Vec::new());
            opts.recycle = method == Method::Recycle;
            opts.shred = method == Method::Shred;
            opts.threads = Some(4);
            opts.impact = Some(zap::parallelism::Impact::Low);
            let report = Observation::begin(&opts, true)
                .finish(&opts, 1, vec![("x".into(), "Access denied".into())])
                .unwrap();
            assert_eq!(report.method, method);
            assert_eq!(report.threads, Some(4));
            assert!(report.no_journal);
            assert_eq!(report.impact, zap::parallelism::Impact::Low);
        }
    }
    #[test]
    fn hud_does_not_convert_skipped_roots_to_successes() {
        use zap::status::{StatusMode, StatusStore};
        let store = StatusStore::new(StatusMode::Delete, Some(4));
        record_root_outcomes(
            &store,
            &[
                ("a".into(), None),
                ("b".into(), Some("cancelled by user".into())),
            ],
        );
        record_root_outcomes(
            &store,
            &[
                ("c".into(), Some("Access denied".into())),
                ("d".into(), Some("shred cancelled".into())),
            ],
        );
        let s = store.snapshot();
        assert_eq!((s.succeeded, s.failed, s.skipped), (1, 1, 2));
    }

    #[test]
    fn hud_explicit_preview_counts_processed_without_reporting_a_deletion() {
        use zap::status::{StatusMode, StatusStore};
        let dir = std::env::temp_dir().join(format!("zapw-check-{:032x}", rand::random::<u128>()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("тест.txt");
        fs::write(&path, b"keep").unwrap();
        let mut options = test_options(vec![path.clone()]);
        options.dry_run = true;
        let store = StatusStore::new(StatusMode::Preview, Some(1));
        assert!(run_silent_delete_collect_with_status(
            &options,
            Language::Russian,
            Some(&store),
            &mut Observation::default()
        )
        .is_empty());
        let s = store.snapshot();
        assert_eq!(
            (s.processed, s.succeeded, s.failed, s.entries_removed),
            (1, 1, 0, 0)
        );
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn worker_error_dialog_is_localized_and_limits_paths() {
        let failed: Vec<_> = (0..4)
            .map(|i| {
                (
                    PathBuf::from(format!("case{i}")),
                    "Access denied".to_owned(),
                )
            })
            .collect();
        let report = FailureReport::new(Method::Recycle, 3, 0, failed);
        let ru = emergency_message(&report, Language::Russian);
        assert!(
            ru.contains("3 из 7")
                && ru.contains("Отказано в доступе: 4")
                && ru.contains("корзину")
                && !ru.contains("case")
        );
        let en = emergency_message(&report, Language::English);
        assert!(
            en.contains("Recycle Bin") && en.contains("Access denied: 4") && !en.contains("case")
        );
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
        let store = zap::status::StatusStore::new(zap::status::StatusMode::Delete, None);
        let mut observation = Observation::default();
        for only_empty in [false, true] {
            if only_empty {
                options.filter = FilterConfig::default();
                options.only_empty = true;
            }
            for path in [root.clone(), root.join("keep.txt")] {
                options.paths = vec![path];
                assert!(run_silent_delete_collect_with_status(
                    &options,
                    Language::English,
                    Some(&store),
                    &mut observation
                )
                .is_empty());
            }
        }
        let snapshot = store.snapshot();
        assert_eq!(
            (
                snapshot.succeeded,
                snapshot.failed,
                snapshot.skipped,
                observation.completed
            ),
            (0, 0, 4, 0)
        );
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

        let store = zap::status::StatusStore::new(zap::status::StatusMode::Delete, None);
        let options = test_options(vec![first.clone(), second.clone()]);
        let outcomes = run_silent_delete_outcomes(&options, Language::English, Some(&store));
        assert!(outcomes.iter().all(|(_, error)| error.is_none()));
        assert_eq!(store.snapshot().total, Some(2));
        assert!(!first.exists());
        assert!(!second.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_batch_leader_collects_follower_before_deletion() {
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

        let initial = root.join("initial.txt");
        let late = root.join("late.txt");
        fs::write(&initial, b"initial").unwrap();
        fs::write(&late, b"late").unwrap();
        let leader = batch::publish_group(&paths_dir, &lock_file, &[initial.clone(), late.clone()])
            .unwrap()
            .unwrap();

        // Validate one group before any delete, including a duplicate of the
        // initial selection. This replaces the old destructive late drain.
        assert!(
            batch::publish_group(&paths_dir, &lock_file, std::slice::from_ref(&initial))
                .unwrap()
                .is_none()
        );
        let combined = batch::finish_group(&paths_dir, &lock_file, Some(leader)).unwrap();
        assert_eq!(combined.len(), 2);
        assert!(combined.contains(&initial) && combined.contains(&late));
        assert!(initial.exists() && late.exists());
        let remaining: Vec<_> = combined.into_iter().filter(|p| p != &initial).collect();
        assert!(run_silent_delete(&test_options(remaining)));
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
