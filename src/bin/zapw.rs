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
const SILENT_THRESHOLD_BUDGET: Duration = Duration::from_millis(250);
const SPAWN_DEPTH_ENV: &str = "ZAP_SPAWN_DEPTH";
const MAX_SPAWN_DEPTH: u32 = 2;
const WORKER_SEMAPHORE_NAME: &str = r"Local\ZapWorkerConcurrencySlots";
const MAX_CONCURRENT_WORKERS: i32 = 4;

fn next_spawn_depth_from(raw: Option<&str>) -> Option<u32> {
    let current = raw
        .and_then(|value| value.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if current >= MAX_SPAWN_DEPTH {
        None
    } else {
        Some(current + 1)
    }
}

fn next_spawn_depth() -> Option<u32> {
    let raw = std::env::var(SPAWN_DEPTH_ENV).ok();
    next_spawn_depth_from(raw.as_deref())
}

#[cfg(windows)]
struct WorkerSlotGuard {
    handle: *mut std::ffi::c_void,
    acquired: bool,
}

#[cfg(not(windows))]
struct WorkerSlotGuard;

impl WorkerSlotGuard {
    fn acquire() -> Option<Self> {
        Self::acquire_named(WORKER_SEMAPHORE_NAME, MAX_CONCURRENT_WORKERS)
    }

    #[cfg(windows)]
    fn acquire_named(name: &str, max_slots: i32) -> Option<Self> {
        use std::ffi::c_void;

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateSemaphoreW(
                attrs: *const c_void,
                initial_count: i32,
                maximum_count: i32,
                name: *const u16,
            ) -> *mut c_void;
            fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }

        const WAIT_OBJECT_0: u32 = 0x0000_0000;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        const WAIT_POLL_MS: u32 = 100;

        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: `wide` is NUL-terminated and outlives `CreateSemaphoreW`.
        let handle =
            unsafe { CreateSemaphoreW(std::ptr::null(), max_slots, max_slots, wide.as_ptr()) };
        if handle.is_null() {
            // Fail open if the OS refuses to create the named semaphore.
            return Some(Self {
                handle,
                acquired: false,
            });
        }

        loop {
            if zap::stop::is_stop_requested() {
                // SAFETY: `handle` is a valid non-null semaphore handle.
                unsafe {
                    CloseHandle(handle);
                }
                return None;
            }
            // SAFETY: `handle` is a valid non-null semaphore handle.
            let wait = unsafe { WaitForSingleObject(handle, WAIT_POLL_MS) };
            match wait {
                WAIT_OBJECT_0 => {
                    return Some(Self {
                        handle,
                        acquired: true,
                    });
                }
                WAIT_TIMEOUT => continue,
                _ => {
                    // Unexpected wait failure: close handle and fail open.
                    // SAFETY: `handle` is a valid non-null semaphore handle.
                    unsafe {
                        CloseHandle(handle);
                    }
                    return Some(Self {
                        handle: std::ptr::null_mut(),
                        acquired: false,
                    });
                }
            }
        }
    }

    #[cfg(not(windows))]
    fn acquire_named(_name: &str, _max_slots: i32) -> Option<Self> {
        if zap::stop::is_stop_requested() {
            None
        } else {
            Some(Self)
        }
    }
}

#[cfg(windows)]
impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        use std::ffi::c_void;

        #[link(name = "kernel32")]
        extern "system" {
            fn ReleaseSemaphore(
                handle: *mut c_void,
                release_count: i32,
                previous_count: *mut i32,
            ) -> i32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }

        if !self.handle.is_null() {
            // SAFETY: `self.handle` is a valid semaphore handle owned by this guard.
            unsafe {
                if self.acquired {
                    let _ = ReleaseSemaphore(self.handle, 1, std::ptr::null_mut());
                }
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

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
    std::panic::set_hook(Box::new(|_| {
        zap::failure_report::diagnostics("zapw-panic", 0);
    }));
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
    let Some(next_depth) = next_spawn_depth() else {
        zap::failure_report::diagnostics("zapw_spawn_depth_limit", 0);
        return false;
    };
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => return false,
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.env(SPAWN_DEPTH_ENV, next_depth.to_string());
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
        ..Default::default()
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
    let Some(_worker_slot) = WorkerSlotGuard::acquire() else {
        return false;
    };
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
    apply_settings(&mut options, &settings);
    let effective_impact = options.impact.unwrap_or_default();
    zap::process_priority::apply_process(effective_impact);

    // Only the elected worker may create a Rayon pool, and only when needed.
    // The status store is deliberately created here, after batch leadership is
    // known, so followers never create duplicate status windows.
    let lang = settings.language.resolve();
    let ru = lang == Language::Russian;

    if !options.dry_run {
        let custom_rules = custom_protected_rules(&settings.custom_protected);
        match check_custom_protected_paths(&options.paths, &custom_rules) {
            CustomProtectionOutcome::Allow => {}
            CustomProtectionOutcome::Block(blocked) => {
                if std::env::var_os("ZAP_HEADLESS").is_none() {
                    let method = if options.recycle {
                        Method::Recycle
                    } else if options.shred {
                        Method::Shred
                    } else {
                        Method::Delete
                    };
                    let skipped = (options.paths.len() as u64).saturating_sub(blocked.len() as u64);
                    let report = FailureReport::from_failures(method, 0, skipped, blocked);
                    notify_failures(&report, lang);
                }
                return false;
            }
            CustomProtectionOutcome::Escalate => {
                return escalate_to_zapg(&options, EscalationReason::CustomProtected, lang);
            }
        }

        if exceeds_silent_threshold(
            &options.paths,
            settings.silent_confirm_max_bytes,
            settings.silent_confirm_max_items,
            SILENT_THRESHOLD_BUDGET,
        ) {
            return escalate_to_zapg(&options, EscalationReason::Threshold, lang);
        }
    }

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
        // A short head start only: loading zapg and the graphics driver takes
        // about a second, and the channel accepts a viewer that appears late.
        if !options.dry_run
            && (options.paths.len() > 1
                || options
                    .paths
                    .first()
                    .is_some_and(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())))
        {
            let _ = shown.recv_timeout(Duration::from_millis(50));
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
        let cancelled = failures.iter().any(|(_, e)| cancelled_outcome(e));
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

fn apply_settings(options: &mut cli::CliOptions, settings: &zap::settings::Settings) {
    if !settings.journal {
        options.no_journal = true;
    }
    if options.threads.is_none() {
        options.threads = settings.threads;
    }
    let configured_impact = options.impact.unwrap_or(settings.impact);
    options.impact = Some(zap::parallelism::effective_impact(
        configured_impact,
        settings.auto_yield_on_battery,
    ));
    if options.shred_passes == zap::shred::DEFAULT_SHRED_PASSES {
        options.shred_passes = zap::shred::clamp_shred_passes(usize::from(settings.shred_passes));
    }
    if settings.instant_vacate {
        options.instant_vacate = true;
    }
}

fn instant_vacate_eligible(options: &cli::CliOptions) -> bool {
    options.instant_vacate
        && !options.dry_run
        && !options.recycle
        && !options.only_empty
        && !options.contents_only
        && options.filter.is_empty()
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
        last_resort_box("Zap", &emergency_message(report, lang));
    }
}

/// zapw has no console, so text on stderr would be lost with the viewer.
fn last_resort_box(title: &str, text: &str) {
    #[cfg(all(windows, not(test)))]
    if std::env::var_os("ZAP_HEADLESS").is_none() {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(
                owner: *mut std::ffi::c_void,
                text: *const u16,
                title: *const u16,
                flags: u32,
            ) -> i32;
        }
        const MB_ICONWARNING: u32 = 0x30;
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (title, text) = (wide(title), wide(text));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_ICONWARNING,
            );
        }
        return;
    }
    eprintln!("{title}: {text}");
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
        last_resort_box(
            &notice.title,
            &format!("{}\n\n{}", notice.message, notice.hint),
        );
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

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Fast, bounded check before silent deletion. Walks target paths without
/// following symlinks or Windows reparse points, stopping immediately once
/// `max_bytes` or `max_items` is exceeded or `time_budget` elapses.
fn exceeds_silent_threshold(
    paths: &[PathBuf],
    max_bytes: u64,
    max_items: u64,
    time_budget: Duration,
) -> bool {
    if max_bytes == 0 && max_items == 0 {
        return false;
    }

    let start = std::time::Instant::now();
    let mut items: u64 = 0;
    let mut bytes: u64 = 0;
    let mut dir_stack: Vec<PathBuf> = Vec::new();

    for path in paths {
        if start.elapsed() >= time_budget {
            return true;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        items = items.saturating_add(1);
        if max_items > 0 && items > max_items {
            return true;
        }
        if is_reparse_or_symlink(&meta) {
            continue;
        }
        if meta.is_file() {
            bytes = bytes.saturating_add(meta.len());
            if max_bytes > 0 && bytes > max_bytes {
                return true;
            }
        } else if meta.is_dir() {
            dir_stack.push(path.clone());
        }
    }

    while let Some(dir) = dir_stack.pop() {
        if start.elapsed() >= time_budget {
            return true;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            if items.is_multiple_of(64) && start.elapsed() >= time_budget {
                return true;
            }
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            items = items.saturating_add(1);
            if max_items > 0 && items > max_items {
                return true;
            }
            if is_reparse_or_symlink(&meta) {
                continue;
            }
            if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                if max_bytes > 0 && bytes > max_bytes {
                    return true;
                }
            } else if meta.is_dir() {
                dir_stack.push(entry.path());
            }
        }
    }

    false
}

#[derive(Debug, PartialEq, Eq)]
enum CustomProtectionOutcome {
    Allow,
    Escalate,
    Block(Vec<(PathBuf, String)>),
}

fn custom_protected_rules(
    entries: &[zap::settings::CustomProtectedEntry],
) -> Vec<zap::protect::CustomProtectedRule> {
    entries
        .iter()
        .map(|entry| zap::protect::CustomProtectedRule {
            pattern: entry.pattern.clone(),
            level: if entry.block {
                zap::protect::CustomProtectLevel::Block
            } else {
                zap::protect::CustomProtectLevel::DoubleConfirm
            },
        })
        .collect()
}

fn check_custom_protected_paths(
    paths: &[PathBuf],
    rules: &[zap::protect::CustomProtectedRule],
) -> CustomProtectionOutcome {
    if rules.is_empty() {
        return CustomProtectionOutcome::Allow;
    }

    let mut blocked = Vec::new();
    let mut needs_confirm = false;

    for path in paths {
        let mut matched = zap::protect::check_custom_protected(path, rules);
        if !matches!(
            matched.as_ref().map(|m| m.level),
            Some(zap::protect::CustomProtectLevel::Block)
        ) {
            if let Ok(meta) = fs::symlink_metadata(path) {
                if !is_reparse_or_symlink(&meta) {
                    if let Ok(canonical) = zap::protect::sanitize_path(path) {
                        if let Some(canon_match) =
                            zap::protect::check_custom_protected(&canonical, rules)
                        {
                            if canon_match.level == zap::protect::CustomProtectLevel::Block
                                || matched.is_none()
                            {
                                matched = Some(canon_match);
                            }
                        }
                    }
                }
            }
        }

        if let Some(m) = matched {
            match m.level {
                zap::protect::CustomProtectLevel::Block => {
                    blocked.push((
                        path.clone(),
                        format!(
                            "refusing to delete custom-protected path (matched rule: {})",
                            m.pattern
                        ),
                    ));
                }
                zap::protect::CustomProtectLevel::DoubleConfirm => {
                    needs_confirm = true;
                }
            }
        }
    }

    if !blocked.is_empty() {
        CustomProtectionOutcome::Block(blocked)
    } else if needs_confirm {
        CustomProtectionOutcome::Escalate
    } else {
        CustomProtectionOutcome::Allow
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EscalationReason {
    Threshold,
    CustomProtected,
}

fn format_escalation_launch_error(
    reason: EscalationReason,
    err: &std::io::Error,
    lang: Language,
) -> String {
    let ru = lang == Language::Russian;
    match (reason, ru) {
        (EscalationReason::Threshold, true) => format!(
            "Выбор превышает порог тихого удаления, но не удалось запустить zapg.exe для подтверждения ({err}).\n\nНи один файл не был удалён. Проверьте установку zapg.exe."
        ),
        (EscalationReason::Threshold, false) => format!(
            "Selection exceeds the silent-delete threshold, but zapg.exe could not be launched for confirmation ({err}).\n\nNo files were deleted. Check your zapg.exe installation."
        ),
        (EscalationReason::CustomProtected, true) => format!(
            "Выбор содержит защищённый путь, требующий подтверждения, но не удалось запустить zapg.exe ({err}).\n\nНи один файл не был удалён. Проверьте установку zapg.exe."
        ),
        (EscalationReason::CustomProtected, false) => format!(
            "Selection contains a protected path requiring confirmation, but zapg.exe could not be launched ({err}).\n\nNo files were deleted. Check your zapg.exe installation."
        ),
    }
}

fn launch_zapg_confirmation_with(
    zapg_exe: &Path,
    options: &cli::CliOptions,
    reason: EscalationReason,
    lang: Language,
) -> Result<(), String> {
    let Some(next_depth) = next_spawn_depth() else {
        zap::failure_report::diagnostics("zapw_spawn_depth_limit", options.paths.len());
        let err = std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "spawn recursion depth limit reached",
        );
        return Err(format_escalation_launch_error(reason, &err, lang));
    };
    let handoff = batch::batch_root().join(format!(
        "zapw-escalate-{}-{:016x}.paths",
        std::process::id(),
        rand::random::<u64>()
    ));
    if let Err(err) = batch::write_paths_file(&handoff, &options.paths) {
        return Err(format_escalation_launch_error(reason, &err, lang));
    }

    let mut cmd = std::process::Command::new(zapg_exe);
    cmd.env(SPAWN_DEPTH_ENV, next_depth.to_string());
    if options.recycle {
        cmd.arg("--recycle");
    } else if options.shred {
        cmd.arg("--shred");
    } else {
        cmd.arg("--delete");
    }
    if options.no_journal {
        cmd.arg("--no-journal");
    }
    if let Some(threads) = options.threads {
        cmd.arg("--threads").arg(threads.to_string());
    }
    if let Some(impact) = options.impact {
        cmd.arg("--impact").arg(impact.key());
    }
    cmd.arg("--consume-paths-file").arg(&handoff);

    match cmd.spawn() {
        Ok(_) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&handoff);
            Err(format_escalation_launch_error(reason, &err, lang))
        }
    }
}

fn escalate_to_zapg(options: &cli::CliOptions, reason: EscalationReason, lang: Language) -> bool {
    let exe_name = if cfg!(windows) { "zapg.exe" } else { "zapg" };
    let zapg_exe = match std::env::current_exe() {
        Ok(exe) => exe.with_file_name(exe_name),
        Err(err) => {
            let msg = format_escalation_launch_error(reason, &err, lang);
            zap::failure_report::diagnostics("escalation_launch_failed", options.paths.len());
            last_resort_box("Zap", &msg);
            return false;
        }
    };
    match launch_zapg_confirmation_with(&zapg_exe, options, reason, lang) {
        Ok(()) => true,
        Err(msg) => {
            zap::failure_report::diagnostics("escalation_launch_failed", options.paths.len());
            last_resort_box("Zap", &msg);
            false
        }
    }
}

/// Capture retry file identities in parallel inside a Rayon pool when the
/// selection is large enough to benefit, matching `zapg` behavior.
fn capture_retry_identities(
    ids: &mut RetryIdentities,
    paths: &[PathBuf],
    threads: Option<usize>,
    impact: zap::parallelism::Impact,
) {
    const PARALLEL_THRESHOLD: usize = 32;
    const CHUNK_SIZE: usize = 256;

    let capture_chunks = |ids: &mut RetryIdentities| {
        for chunk in paths.chunks(CHUNK_SIZE) {
            if zap::stop::is_stop_requested() {
                break;
            }
            ids.capture(chunk);
        }
    };

    if paths.len() < PARALLEL_THRESHOLD || rayon::current_thread_index().is_some() {
        capture_chunks(ids);
        return;
    }

    if let Some(workers) = threads {
        if let Ok(pool) = zap::parallelism::deletion_pool(Some(workers), impact) {
            pool.install(|| capture_chunks(ids));
            return;
        }
    } else {
        zap::parallelism::init_global_pool_for(impact);
        rayon::join(|| capture_chunks(ids), || {});
        return;
    }

    capture_chunks(ids);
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
        capture_retry_identities(
            ids,
            &options.paths,
            options.threads,
            options.impact.unwrap_or_default(),
        );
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
        && !options.contents_only
        && options.filter.is_empty()
    {
        let impact = options.impact.unwrap_or_default();
        let vacate_dirs = instant_vacate_eligible(options);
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
                    delete::delete_partitioned_files_bulk_with_shred_passes(
                        &partition.files,
                        options.shred,
                        options.shred_passes,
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
                let mut staged_to_original: std::collections::HashMap<PathBuf, PathBuf> =
                    std::collections::HashMap::new();
                let dirs_to_delete: Vec<PathBuf> = partition
                    .dirs
                    .iter()
                    .map(|dir| {
                        if vacate_dirs {
                            if let zap::instant_vacate::VacateOutcome::Vacated(vacated) =
                                zap::instant_vacate::try_vacate_directory(dir)
                            {
                                staged_to_original.insert(vacated.staged_path.clone(), dir.clone());
                                return vacated.staged_path;
                            }
                        }
                        dir.clone()
                    })
                    .collect();
                let callback = |done: u64| {
                    if let Some(store) = status {
                        // TreeDeleter reports a cumulative count across the
                        // directory group, not a delta per callback.
                        store.update(|s| s.entries_removed = file_base.saturating_add(done));
                    }
                };
                let dir_failures = delete::delete_partitioned_dirs_bulk_with_shred_passes(
                    &dirs_to_delete,
                    options.shred,
                    options.shred_passes,
                    false,
                    impact,
                    status.map(|_| &callback as &(dyn Fn(u64) + Sync)),
                );
                let mut failed_staged = std::collections::HashSet::new();
                for (dir, err) in dir_failures {
                    if let Some(original) = staged_to_original.get(&dir) {
                        failed_staged.insert(dir);
                        failures.insert(original.clone(), err.to_string());
                    } else {
                        failures.insert(dir, err.to_string());
                    }
                }
                for staged in staged_to_original.keys() {
                    if !failed_staged.contains(staged) {
                        zap::instant_vacate::mark_vacated_cleaned(staged);
                    }
                }
            } else if let Some(dir) = partition.dirs.first() {
                if zap::stop::is_stop_requested() {
                    failures.insert(dir.clone(), "cancelled by user".to_owned());
                } else {
                    let vacated = if vacate_dirs {
                        match zap::instant_vacate::try_vacate_directory(dir) {
                            zap::instant_vacate::VacateOutcome::Vacated(v) => Some(v),
                            zap::instant_vacate::VacateOutcome::FallbackRequired(_) => None,
                        }
                    } else {
                        None
                    };
                    let target_dir = vacated
                        .as_ref()
                        .map(|v| v.staged_path.as_path())
                        .unwrap_or(dir.as_path());
                    let mut opts = options.to_delete_options(true, false).silent();
                    if let Some(store) = status.cloned() {
                        opts = opts.with_progress(std::sync::Arc::new(move |done| {
                            store.update(|s| {
                                s.entries_removed = file_base.saturating_add(done);
                            });
                        }));
                    }
                    match delete::delete_path(target_dir, opts) {
                        Ok(()) => {
                            if let Some(v) = vacated {
                                zap::instant_vacate::mark_vacated_cleaned(&v.staged_path);
                            }
                        }
                        Err(err) => {
                            failures.insert(dir.clone(), err.to_string());
                        }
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
            let vacated = if is_dir && instant_vacate_eligible(options) {
                match zap::instant_vacate::try_vacate_directory(path) {
                    zap::instant_vacate::VacateOutcome::Vacated(v) => Some(v),
                    zap::instant_vacate::VacateOutcome::FallbackRequired(_) => None,
                }
            } else {
                None
            };
            let target_path = vacated
                .as_ref()
                .map(|v| v.staged_path.as_path())
                .unwrap_or(path);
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
            let res = delete::delete_path_outcome(target_path, opts);
            if matches!(res, Ok(delete::DeleteOutcome::Completed)) {
                if let Some(v) = vacated {
                    zap::instant_vacate::mark_vacated_cleaned(&v.staged_path);
                }
            }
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
            ..Default::default()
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

    #[test]
    fn exceeds_silent_threshold_honors_disabled_item_and_byte_limits() {
        let root = std::env::temp_dir().join(format!(
            "zapw-threshold-test-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.bin"), vec![0u8; 100]).unwrap();
        fs::write(root.join("b.bin"), vec![0u8; 100]).unwrap();

        let targets = vec![root.clone()];
        // Disabled (0/0) always returns false.
        assert!(!exceeds_silent_threshold(
            &targets,
            0,
            0,
            SILENT_THRESHOLD_BUDGET
        ));
        // Under/at threshold: 3 items (root + 2 files), 200 bytes.
        assert!(!exceeds_silent_threshold(
            &targets,
            200,
            3,
            SILENT_THRESHOLD_BUDGET
        ));
        // Exceeds item count.
        assert!(exceeds_silent_threshold(
            &targets,
            0,
            2,
            SILENT_THRESHOLD_BUDGET
        ));
        // Exceeds byte count.
        assert!(exceeds_silent_threshold(
            &targets,
            199,
            0,
            SILENT_THRESHOLD_BUDGET
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn exceeds_silent_threshold_does_not_follow_symlinks() {
        let root = std::env::temp_dir().join(format!(
            "zapw-threshold-symlink-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let outside = root.join("outside");
        let target = root.join("target");
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&target).unwrap();
        let big_file = outside.join("big.bin");
        fs::write(&big_file, vec![0u8; 4096]).unwrap();
        for i in 0..10 {
            fs::write(outside.join(format!("extra-{i}.txt")), b"data").unwrap();
        }

        let dir_link = target.join("dir_link");
        let file_link = target.join("file_link");
        #[cfg(windows)]
        let link_result = std::os::windows::fs::symlink_dir(&outside, &dir_link)
            .and_then(|()| std::os::windows::fs::symlink_file(&big_file, &file_link));
        #[cfg(unix)]
        let link_result = std::os::unix::fs::symlink(&outside, &dir_link)
            .and_then(|()| std::os::unix::fs::symlink(&big_file, &file_link));

        if let Err(err) = link_result {
            if err.kind() == std::io::ErrorKind::PermissionDenied {
                let _ = fs::remove_dir_all(&root);
                return;
            }
            panic!("failed to create test symlinks: {err}");
        }

        // Only 3 items (target + 2 links) and 0 bytes if symlinks are not followed.
        assert!(!exceeds_silent_threshold(
            std::slice::from_ref(&target),
            1024,
            5,
            SILENT_THRESHOLD_BUDGET
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zapg_launch_failure_surfaces_explicit_error_and_preserves_target() {
        let root = std::env::temp_dir().join(format!(
            "zapw-escalate-fail-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        let victim = root.join("keep.txt");
        fs::write(&victim, b"must survive").unwrap();

        let missing_zapg = root.join("nonexistent-zapg.exe");
        let options = test_options(vec![victim.clone()]);

        let err_en = launch_zapg_confirmation_with(
            &missing_zapg,
            &options,
            EscalationReason::Threshold,
            Language::English,
        )
        .expect_err("missing zapg.exe must return an explicit error");
        assert!(err_en.contains("zapg.exe"), "{err_en}");
        assert!(err_en.contains("No files were deleted"), "{err_en}");

        let err_ru = launch_zapg_confirmation_with(
            &missing_zapg,
            &options,
            EscalationReason::CustomProtected,
            Language::Russian,
        )
        .expect_err("missing zapg.exe must return an explicit error");
        assert!(err_ru.contains("zapg.exe"), "{err_ru}");
        assert!(err_ru.contains("Ни один файл не был удалён"), "{err_ru}");

        assert!(
            victim.exists(),
            "failed escalation must never delete targets"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn custom_protected_paths_block_takes_precedence_over_double_confirm() {
        let rules = custom_protected_rules(&[
            zap::settings::CustomProtectedEntry {
                pattern: "*.kdbx".to_owned(),
                block: true,
            },
            zap::settings::CustomProtectedEntry {
                pattern: "*.env".to_owned(),
                block: false,
            },
        ]);

        assert_eq!(
            check_custom_protected_paths(&[PathBuf::from("notes.txt")], &rules),
            CustomProtectionOutcome::Allow
        );
        assert_eq!(
            check_custom_protected_paths(&[PathBuf::from("prod.env")], &rules),
            CustomProtectionOutcome::Escalate
        );
        match check_custom_protected_paths(
            &[PathBuf::from("prod.env"), PathBuf::from("vault.kdbx")],
            &rules,
        ) {
            CustomProtectionOutcome::Block(blocked) => {
                assert_eq!(blocked.len(), 1);
                assert_eq!(blocked[0].0, PathBuf::from("vault.kdbx"));
                assert!(blocked[0].1.starts_with("refusing to delete "));
            }
            other => panic!("expected Block, got {other:?}"),
        }
    }

    #[test]
    fn parallel_retry_identity_capture_handles_large_batch() {
        let root = std::env::temp_dir().join(format!(
            "zapw-retry-par-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        let paths: Vec<PathBuf> = (0..40)
            .map(|i| {
                let p = root.join(format!("item-{i:02}.txt"));
                fs::write(&p, format!("payload-{i}")).unwrap();
                p
            })
            .collect();

        let mut ids = RetryIdentities::default();
        capture_retry_identities(&mut ids, &paths, None, zap::parallelism::Impact::Balanced);
        let failures: Vec<(PathBuf, String)> = paths
            .iter()
            .map(|p| (p.clone(), "File in use (os error 32)".to_owned()))
            .collect();
        let report =
            FailureReport::from_failures(Method::Delete, 0, 0, failures).with_identities(ids);
        assert_eq!(report.retry_candidates(), paths.len());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_settings_wires_shred_passes_instant_vacate_and_impact() {
        let mut options = test_options(vec![PathBuf::from("sample")]);
        options.impact = None;
        let settings = zap::settings::Settings {
            shred_passes: 7,
            instant_vacate: true,
            impact: zap::parallelism::Impact::Fast,
            auto_yield_on_battery: true,
            ..zap::settings::Settings::default()
        };
        apply_settings(&mut options, &settings);
        assert_eq!(options.shred_passes, 7);
        assert!(options.instant_vacate);
        assert_eq!(
            options.impact,
            Some(zap::parallelism::effective_impact(
                zap::parallelism::Impact::Fast,
                true
            ))
        );

        // Explicit CLI --shred-passes is preserved over settings.shred_passes.
        let mut explicit = test_options(vec![PathBuf::from("sample")]);
        explicit.shred_passes = 5;
        apply_settings(&mut explicit, &settings);
        assert_eq!(explicit.shred_passes, 5);
    }

    #[test]
    fn instant_vacate_is_disabled_for_dry_run_recycle_and_filtered_modes() {
        let mut options = test_options(vec![PathBuf::from("dir")]);
        options.instant_vacate = true;
        assert!(instant_vacate_eligible(&options));

        options.dry_run = true;
        assert!(!instant_vacate_eligible(&options));
        options.dry_run = false;

        options.recycle = true;
        assert!(!instant_vacate_eligible(&options));
        options.recycle = false;

        options.only_empty = true;
        assert!(!instant_vacate_eligible(&options));
        options.only_empty = false;

        options.contents_only = true;
        assert!(!instant_vacate_eligible(&options));
        options.contents_only = false;

        options
            .filter
            .includes
            .push(glob::Pattern::new("*.tmp").unwrap());
        assert!(!instant_vacate_eligible(&options));
    }

    #[test]
    fn next_spawn_depth_from_enforces_limit_and_handles_invalid_values() {
        assert_eq!(next_spawn_depth_from(None), Some(1));
        assert_eq!(next_spawn_depth_from(Some("0")), Some(1));
        assert_eq!(next_spawn_depth_from(Some("1")), Some(2));
        assert_eq!(next_spawn_depth_from(Some("2")), None);
        assert_eq!(next_spawn_depth_from(Some("99")), None);
        assert_eq!(next_spawn_depth_from(Some("garbage")), Some(1));
    }

    #[test]
    fn worker_slot_guard_acquires_and_releases_slots_cleanly() {
        let _serial = zap::stop::TEST_FLAG_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        zap::stop::reset();

        let sem_name = format!(
            r"Local\ZapWorkerSlotTest-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        );
        let first = WorkerSlotGuard::acquire_named(&sem_name, 2).expect("first slot");
        let second = WorkerSlotGuard::acquire_named(&sem_name, 2).expect("second slot");

        #[cfg(windows)]
        {
            use std::sync::{
                atomic::{AtomicBool, Ordering},
                Arc,
            };

            let acquired_third = Arc::new(AtomicBool::new(false));
            let acquired_flag = Arc::clone(&acquired_third);
            let waiter_name = sem_name.clone();
            let waiter = thread::spawn(move || {
                let guard = WorkerSlotGuard::acquire_named(&waiter_name, 2);
                assert!(guard.is_some());
                acquired_flag.store(true, Ordering::Release);
                drop(guard);
            });

            thread::sleep(Duration::from_millis(50));
            assert!(
                !acquired_third.load(Ordering::Acquire),
                "third worker must wait while both slots are held"
            );

            drop(first);
            waiter.join().expect("waiter thread should finish");
            assert!(
                acquired_third.load(Ordering::Acquire),
                "third worker must acquire slot once one is released"
            );
        }

        #[cfg(not(windows))]
        drop(first);

        drop(second);
        let reacquired = WorkerSlotGuard::acquire_named(&sem_name, 2);
        assert!(reacquired.is_some());
    }
}
