use indicatif::ProgressStyle;
use owo_colors::{AnsiColors, OwoColorize};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
#[cfg(any(not(windows), test))]
use std::fs;
use std::fs::OpenOptions;
use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zap::{batch, cli, delete, failure_report, journal, lock_inspector, protect, size, stop};

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
static CONSOLE_ALLOCATED: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
mod console;

macro_rules! styled {
    ($value:expr, $($style:tt)+) => {{
        let value=$value;
        if console::color(false) {value.$($style)+.to_string()} else {value.to_string()}
    }};
}

const MAX_PATHS_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LOCK_INSPECTIONS: usize = 32;

fn is_json_mode() -> bool {
    console::output().json || console::output().json_stream
}

fn free_console_if_allocated() {
    #[cfg(windows)]
    if CONSOLE_ALLOCATED.load(Ordering::SeqCst) {
        free_console();
    }
}

#[derive(Serialize)]
struct ErrorDocument<'a> {
    version: u8,
    kind: &'static str,
    mode: &'static str,
    exit_code: i32,
    error_code: &'a str,
    retryable: bool,
    hint: Option<&'a str>,
    message: &'a str,
    error: &'a str,
    results: [(); 0],
}

fn emit_json_error(
    exit_code: i32,
    error_code: &str,
    retryable: bool,
    hint: Option<&str>,
    message: &str,
) -> ! {
    let doc = ErrorDocument {
        version: 1,
        kind: "error",
        mode: "error",
        exit_code,
        error_code,
        retryable,
        hint,
        message,
        error: message,
        results: [],
    };
    println!(
        "{}",
        serde_json::to_string(&doc).expect("serializable error document")
    );
    free_console_if_allocated();
    std::process::exit(exit_code);
}

fn fail_structured(
    exit_code: i32,
    error_code: &str,
    retryable: bool,
    hint: Option<&str>,
    err: &io::Error,
    force_exit_code_in_text: bool,
) -> bool {
    let msg = err.to_string();
    if is_json_mode() {
        emit_json_error(exit_code, error_code, retryable, hint, &msg);
    }
    if console::color(false) {
        cli::print_error(err);
    } else {
        eprintln!(" ERROR  {err}");
    }
    if force_exit_code_in_text && exit_code != 0 {
        free_console_if_allocated();
        std::process::exit(exit_code);
    }
    false
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        failure_report::diagnostics("cli-panic", 0);
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()))
            .unwrap_or_else(|| "unknown location".to_owned());
        let _ = writeln!(
            io::stderr().lock(),
            "Zap encountered an unexpected internal error ({location})."
        );
    }));
}

fn install_ctrlc_handler() {
    let _ = ctrlc::set_handler(|| {
        stop::request_stop();
        if stop::stop_request_count() >= 2 {
            free_console_if_allocated();
            std::process::exit(4);
        }
    });
}

fn main() {
    install_panic_hook();
    let start = Instant::now();

    let mut output = cli::Console::default();
    let action = cli::parse_console(std::env::args_os().skip(1), &mut output);
    console::init(output);
    let action = action.unwrap_or_else(|err| {
        let code = cli::error_code_for(&err);
        let hint = cli::hint_for(&err);
        let msg = err.to_string();
        if is_json_mode() {
            emit_json_error(2, code, false, hint, &msg);
        }
        console::fail(&err, 2);
        if !console::output().quiet {
            eprintln!("Run 'zap --help' for usage.");
        }
        std::process::exit(1);
    });

    let success = match action {
        cli::CliAction::PrintHelp => {
            cli::print_help();
            true
        }
        cli::CliAction::PrintVersion => {
            cli::print_version();
            true
        }
        cli::CliAction::Schema => {
            println!(
                "{}",
                serde_json::to_string_pretty(&zap::schema::cli_schema_json())
                    .expect("serializable CLI schema")
            );
            true
        }
        cli::CliAction::PrintSkill => {
            print!("{}", zap::schema::SKILL_MD);
            true
        }
        cli::CliAction::Mcp => {
            std::process::exit(zap::mcp::run_mcp_stdio());
        }
        cli::CliAction::Completions(shell) => {
            print!("{}", zap::completions::generate_completions(shell));
            true
        }
        cli::CliAction::Sweep(sweep_opts) => run_sweep(sweep_opts),
        cli::CliAction::ShowJournal(count) => show_journal(count),
        cli::CliAction::Run(mut options) => {
            install_ctrlc_handler();
            let settings = zap::settings::Settings::load();
            options.no_journal |= !settings.journal;
            let configured_impact = options.impact.unwrap_or(settings.impact);
            let effective_impact = zap::parallelism::effective_impact(
                configured_impact,
                settings.auto_yield_on_battery,
            );
            options.impact = Some(effective_impact);
            options.threads = options.threads.or(settings.threads);
            if options.threads.is_none() {
                let auto_workers = zap::parallelism::worker_count_for(None, effective_impact);
                let avail_pct = zap::process_priority::available_memory_percent();
                let capped = if effective_impact == zap::parallelism::Impact::Fast {
                    // Fast profile uses ~11 MiB RAM; only throttle under critical OOM pressure.
                    if avail_pct.is_some_and(|p| p <= 5) {
                        auto_workers.clamp(1, 2)
                    } else {
                        auto_workers
                    }
                } else {
                    zap::process_priority::cap_workers_for_memory_percent(auto_workers, avail_pct)
                };
                if capped < auto_workers {
                    options.threads = Some(capped);
                }
            }
            zap::process_priority::apply_process(effective_impact);
            let custom_rules = custom_rules_from_settings(&settings);
            if options.batch {
                run_batch(&options, &custom_rules, start)
            } else {
                run_delete(options, &custom_rules, start)
            }
        }
    };

    free_console_if_allocated();

    if !success {
        std::process::exit(1);
    }
}

fn custom_rules_from_settings(
    settings: &zap::settings::Settings,
) -> Vec<protect::CustomProtectedRule> {
    settings
        .custom_protected
        .iter()
        .map(|entry| protect::CustomProtectedRule {
            pattern: entry.pattern.clone(),
            level: if entry.block {
                protect::CustomProtectLevel::Block
            } else {
                protect::CustomProtectLevel::DoubleConfirm
            },
        })
        .collect()
}

/// Print the most recent journal entries (newest last) plus the journal
/// location, so users can audit what zap deleted and when.
fn show_journal(count: usize) -> bool {
    let path = journal::journal_path();
    match journal::read_recent(count) {
        Ok(lines) if console::output().json => console::journal(&path, &lines),
        Ok(lines) if lines.is_empty() => {
            println!("Journal is empty ({})", path.display());
            true
        }
        Ok(lines) => {
            println!(
                "{} most recent operations ({}):",
                lines.len(),
                path.display()
            );
            for line in lines {
                println!("{line}");
            }
            true
        }
        Err(err) => fail_structured(
            1,
            cli::error_code_for(&err),
            false,
            cli::hint_for(&err),
            &err,
            false,
        ),
    }
}

// ---------------------------------------------------------------------------
// Sweep subcommand
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct SweepDeleteResult {
    path: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<&'static str>,
}

#[derive(Serialize)]
struct SweepJsonDocument<'a> {
    version: u8,
    kind: &'static str,
    mode: &'static str,
    exit_code: i32,
    root: &'a Path,
    candidates: &'a [zap::sweep::SweepCandidate],
    total_bytes: u64,
    total_files: u64,
    skipped_dirs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    deleted: Option<Vec<SweepDeleteResult>>,
}

fn run_sweep(mut sweep_opts: cli::SweepCliOptions) -> bool {
    install_ctrlc_handler();
    let settings = zap::settings::Settings::load();
    let effective_impact =
        zap::parallelism::effective_impact(sweep_opts.impact, settings.auto_yield_on_battery);
    zap::process_priority::apply_process(effective_impact);
    if sweep_opts.threads.is_none() {
        let auto_workers = zap::parallelism::worker_count_for(None, effective_impact);
        let capped = zap::process_priority::cap_workers_for_memory(auto_workers);
        if capped < auto_workers {
            sweep_opts.threads = Some(capped);
        }
    }
    zap::parallelism::init_global_pool_for(effective_impact);

    let json_output = sweep_opts.json || is_json_mode();
    let scan_opts = zap::sweep::SweepOptions {
        min_age_days: sweep_opts.min_age_days,
        kinds: sweep_opts.kinds.clone(),
        max_depth: None,
        sort_by: sweep_opts.sort,
    };

    let report = match zap::sweep::scan_sweep(&sweep_opts.root, &scan_opts) {
        Ok(report) => report,
        Err(err) => {
            let (exit_code, error_code) = if err.kind() == io::ErrorKind::Interrupted {
                (4, "CANCELLED")
            } else if err.kind() == io::ErrorKind::InvalidInput {
                (3, "INVALID_PATH")
            } else if err.kind() == io::ErrorKind::NotFound {
                (1, "NOT_FOUND")
            } else {
                (1, "IO_ERROR")
            };
            if json_output {
                emit_json_error(exit_code, error_code, false, None, &err.to_string());
            }
            if console::color(false) {
                cli::print_error(&err);
            } else {
                eprintln!(" ERROR  {err}");
            }
            if exit_code == 4 {
                free_console_if_allocated();
                std::process::exit(4);
            }
            return false;
        }
    };

    let should_delete = sweep_opts.force && !sweep_opts.dry_run;
    let mut deleted_results: Option<Vec<SweepDeleteResult>> = None;
    let mut exit_code = 0i32;

    if should_delete {
        let mut results = Vec::with_capacity(report.candidates.len());
        let mut journal_outcomes: Vec<journal::PathOutcome> =
            Vec::with_capacity(report.candidates.len());
        for cand in &report.candidates {
            if stop::is_stop_requested() {
                if exit_code == 0 {
                    exit_code = 4;
                }
                let msg = "cancelled by user".to_owned();
                journal_outcomes.push((
                    std::path::absolute(&cand.path).unwrap_or_else(|_| cand.path.clone()),
                    Some(msg.clone()),
                ));
                results.push(SweepDeleteResult {
                    path: cand.path.to_string_lossy().into_owned(),
                    status: "cancelled",
                    error: Some(msg),
                    error_code: Some("CANCELLED"),
                });
                continue;
            }
            let del_opts = delete::DeleteOptions::default()
                .with_threads(sweep_opts.threads)
                .with_impact(effective_impact)
                .silent();
            match delete::delete_path(&cand.path, del_opts) {
                Ok(()) => {
                    journal_outcomes.push((
                        std::path::absolute(&cand.path).unwrap_or_else(|_| cand.path.clone()),
                        None,
                    ));
                    results.push(SweepDeleteResult {
                        path: cand.path.to_string_lossy().into_owned(),
                        status: "succeeded",
                        error: None,
                        error_code: None,
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    let cancelled = err.kind() == io::ErrorKind::Interrupted
                        || zap::messages::is_cancelled(&msg);
                    if cancelled {
                        if exit_code == 0 {
                            exit_code = 4;
                        }
                    } else {
                        exit_code = 1;
                    }
                    let err_code = if cancelled {
                        "CANCELLED"
                    } else {
                        failure_report::Reason::stable_code_for_message(&msg)
                    };
                    if !json_output && !cancelled {
                        report_error(&cand.path, &err);
                    }
                    journal_outcomes.push((
                        std::path::absolute(&cand.path).unwrap_or_else(|_| cand.path.clone()),
                        Some(msg.clone()),
                    ));
                    results.push(SweepDeleteResult {
                        path: cand.path.to_string_lossy().into_owned(),
                        status: if cancelled { "cancelled" } else { "failed" },
                        error: Some(msg),
                        error_code: Some(err_code),
                    });
                }
            }
        }
        if !sweep_opts.no_journal && settings.journal && !journal::is_disabled_by_env() {
            let _ = if journal_outcomes.len() >= 64 {
                journal::record_compact(journal::JournalAction::Delete, &journal_outcomes)
            } else {
                journal::record(journal::JournalAction::Delete, &journal_outcomes)
            };
        }
        deleted_results = Some(results);
    }

    if json_output {
        let doc = SweepJsonDocument {
            version: 1,
            kind: "sweep",
            mode: "sweep",
            exit_code,
            root: &report.root,
            candidates: &report.candidates,
            total_bytes: report.total_bytes,
            total_files: report.total_files,
            skipped_dirs: report.skipped_dirs,
            deleted: deleted_results,
        };
        println!(
            "{}",
            serde_json::to_string(&doc).expect("serializable sweep report")
        );
        if exit_code != 0 {
            free_console_if_allocated();
            std::process::exit(exit_code);
        }
        return true;
    }

    if !console::output().quiet {
        if report.candidates.is_empty() {
            println!(
                "No developer artifacts found under {}",
                report.root.display()
            );
        } else {
            println!(
                "{:<16} {:>10} {:>6} {:<16} PATH",
                "KIND", "SIZE", "AGE", "MARKER"
            );
            for cand in &report.candidates {
                println!(
                    "{:<16} {:>10} {:>5}d {:<16} {}",
                    cand.kind,
                    size::format_size(cand.size_bytes),
                    cand.project_age_days,
                    cand.marker,
                    cand.path.display()
                );
            }
            println!(
                "\nTotal: {} candidate(s), {} file(s), {} (skipped {} dir(s))",
                report.candidates.len(),
                report.total_files,
                size::format_size(report.total_bytes),
                report.skipped_dirs
            );
            if let Some(ref deleted) = deleted_results {
                let ok_count = deleted.iter().filter(|r| r.status == "succeeded").count();
                let fail_count = deleted.iter().filter(|r| r.status == "failed").count();
                let cancel_count = deleted.iter().filter(|r| r.status == "cancelled").count();
                println!(
                    "Sweep delete: {ok_count} succeeded, {fail_count} failed, {cancel_count} cancelled"
                );
            } else {
                eprintln!("Dry-run only. Re-run with --yes to delete these artifacts.");
            }
        }
    }

    if exit_code == 4 {
        free_console_if_allocated();
        std::process::exit(4);
    }
    exit_code == 0
}

// ---------------------------------------------------------------------------
// Input resolution helpers (--paths-json, --recipe, --git-ignored)
// ---------------------------------------------------------------------------

fn read_paths_json_stdin() -> io::Result<Vec<PathBuf>> {
    let mut buf = String::new();
    let mut handle = io::stdin().lock().take(MAX_PATHS_JSON_BYTES + 1);
    handle.read_to_string(&mut buf)?;
    if buf.len() as u64 > MAX_PATHS_JSON_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--paths-json input exceeds 16 MiB limit",
        ));
    }
    let raw: Vec<String> = serde_json::from_str(&buf).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid JSON array for --paths-json: {err}"),
        )
    })?;
    if raw.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--paths-json array must contain at least one path",
        ));
    }
    let mut budget = batch::InputBudget::default();
    let mut paths = Vec::with_capacity(raw.len());
    for entry in raw {
        if entry.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--paths-json entries must be non-empty strings",
            ));
        }
        let path = PathBuf::from(entry);
        budget.push(&path)?;
        paths.push(path);
    }
    Ok(paths)
}

fn parse_byte_size_spec(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let (number, multiplier): (&str, u64) =
        if let Some(n) = lower.strip_suffix("kb").or_else(|| lower.strip_suffix('k')) {
            (n, 1024)
        } else if let Some(n) = lower.strip_suffix("mb").or_else(|| lower.strip_suffix('m')) {
            (n, 1024 * 1024)
        } else if let Some(n) = lower.strip_suffix("gb").or_else(|| lower.strip_suffix('g')) {
            (n, 1024 * 1024 * 1024)
        } else if let Some(n) = lower.strip_suffix("tb").or_else(|| lower.strip_suffix('t')) {
            (n, 1024_u64.pow(4))
        } else {
            return lower.parse::<u64>().ok();
        };
    let value = number.trim().parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let bytes = value * multiplier as f64;
    if bytes > u64::MAX as f64 {
        return None;
    }
    Some(bytes as u64)
}

fn parse_time_spec_local(s: &str) -> io::Result<std::time::SystemTime> {
    if let Ok(dt) = humantime::parse_rfc3339(s) {
        return Ok(dt);
    }
    match humantime::parse_duration(s) {
        Ok(age) => std::time::SystemTime::now()
            .checked_sub(age)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "duration too large")),
        Err(e) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid recipe date/time or duration '{s}': {e}"),
        )),
    }
}

fn apply_recipe(
    options: &mut cli::CliOptions,
    name: &str,
) -> Result<(), (i32, &'static str, io::Error)> {
    let Some(recipe) = zap::recipes::find_recipe(name) else {
        return Err((
            1,
            "NOT_FOUND",
            io::Error::new(io::ErrorKind::NotFound, format!("recipe not found: {name}")),
        ));
    };

    options.paths.extend(recipe.paths);
    zap::path_utils::dedup_paths(&mut options.paths);

    if !options.recycle && !options.shred && !options.only_empty && !options.quarantine {
        match recipe.mode {
            zap::recipes::RecipeMode::Delete => {}
            zap::recipes::RecipeMode::Recycle => options.recycle = true,
            zap::recipes::RecipeMode::Shred => options.shred = true,
        }
    }

    options.contents_only |= recipe.contents_only;
    options.prune_empty |= recipe.prune_empty;

    for pat in &recipe.includes {
        let compiled = zap::filter::compile_pattern(pat).map_err(|e| {
            (
                2,
                "INVALID_ARGUMENT",
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid recipe include glob '{pat}': {e}"),
                ),
            )
        })?;
        options.filter.includes.push(compiled);
    }
    for pat in &recipe.excludes {
        let compiled = zap::filter::compile_pattern(pat).map_err(|e| {
            (
                2,
                "INVALID_ARGUMENT",
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid recipe exclude glob '{pat}': {e}"),
                ),
            )
        })?;
        options.filter.excludes.push(compiled);
    }
    if options.filter.min_size.is_none() {
        if let Some(ref spec) = recipe.min_size {
            let parsed = parse_byte_size_spec(spec).ok_or_else(|| {
                (
                    2,
                    "INVALID_ARGUMENT",
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("invalid recipe min_size '{spec}'"),
                    ),
                )
            })?;
            options.filter.min_size = Some(parsed);
        }
    }
    if options.filter.max_size.is_none() {
        if let Some(ref spec) = recipe.max_size {
            let parsed = parse_byte_size_spec(spec).ok_or_else(|| {
                (
                    2,
                    "INVALID_ARGUMENT",
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("invalid recipe max_size '{spec}'"),
                    ),
                )
            })?;
            options.filter.max_size = Some(parsed);
        }
    }
    if options.filter.older_than.is_none() {
        if let Some(ref spec) = recipe.older_than {
            let parsed = parse_time_spec_local(spec).map_err(|e| (2, "INVALID_ARGUMENT", e))?;
            options.filter.older_than = Some(parsed);
            options.older_than_spec = Some(spec.clone());
        }
    }
    if options.filter.newer_than.is_none() {
        if let Some(ref spec) = recipe.newer_than {
            let parsed = parse_time_spec_local(spec).map_err(|e| (2, "INVALID_ARGUMENT", e))?;
            options.filter.newer_than = Some(parsed);
            options.newer_than_spec = Some(spec.clone());
        }
    }

    if options.paths.is_empty() {
        return Err((
            2,
            "MISSING_PATHS",
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("recipe '{name}' defines no paths"),
            ),
        ));
    }
    if (options.recycle || options.only_empty) && !options.filter.is_empty() {
        return Err((
            2,
            "CONFLICTING_FLAGS",
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("recipe '{name}' combines filters with --recycle or --only-empty"),
            ),
        ));
    }
    if options.recycle && options.contents_only {
        return Err((
            2,
            "CONFLICTING_FLAGS",
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("recipe '{name}' combines --recycle with --contents-only"),
            ),
        ));
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Plan digest & preview helpers
// ---------------------------------------------------------------------------

fn mode_name(options: &cli::CliOptions) -> &'static str {
    if options.recycle {
        "recycle"
    } else if options.shred {
        "shred"
    } else if options.only_empty {
        "only_empty"
    } else if options.quarantine {
        "quarantine"
    } else if options.schedule_reboot {
        "schedule_reboot"
    } else {
        "delete"
    }
}

fn filter_summary(options: &cli::CliOptions) -> String {
    let mut parts = Vec::new();
    if !options.filter.includes.is_empty() {
        let mut inc: Vec<&str> = options
            .filter
            .includes
            .iter()
            .map(glob::Pattern::as_str)
            .collect();
        inc.sort_unstable();
        parts.push(format!("include={}", inc.join(",")));
    }
    if !options.filter.excludes.is_empty() {
        let mut exc: Vec<&str> = options
            .filter
            .excludes
            .iter()
            .map(glob::Pattern::as_str)
            .collect();
        exc.sort_unstable();
        parts.push(format!("exclude={}", exc.join(",")));
    }
    if let Some(min) = options.filter.min_size {
        parts.push(format!("min_size={min}"));
    }
    if let Some(max) = options.filter.max_size {
        parts.push(format!("max_size={max}"));
    }
    if let Some(ref newer) = options.newer_than_spec {
        parts.push(format!("newer_than={newer}"));
    }
    if let Some(ref older) = options.older_than_spec {
        parts.push(format!("older_than={older}"));
    }
    if options.git_ignored {
        parts.push(format!(
            "git_ignored=1;keep_secrets={}",
            u8::from(options.keep_secrets)
        ));
    }
    parts.join(";")
}

fn compute_options_plan_digest(options: &cli::CliOptions) -> String {
    zap::schema::compute_plan_digest(
        &options.paths,
        mode_name(options),
        options.contents_only,
        options.prune_empty,
        &filter_summary(options),
    )
}

fn preview_mode_for(options: &cli::CliOptions) -> delete::PreviewMode {
    if options.only_empty {
        delete::PreviewMode::OnlyEmpty
    } else if options.recycle {
        delete::PreviewMode::Recycle
    } else {
        delete::PreviewMode::Permanent
    }
}

fn check_custom_block(
    path: &Path,
    rules: &[protect::CustomProtectedRule],
) -> Option<protect::CustomProtectMatch> {
    if rules.is_empty() {
        return None;
    }
    if let Some(m) = protect::check_custom_protected(path, rules) {
        if m.level == protect::CustomProtectLevel::Block {
            return Some(m);
        }
    }
    if let Ok(canon) = protect::sanitize_path(path) {
        if let Some(m) = protect::check_custom_protected(&canon, rules) {
            if m.level == protect::CustomProtectLevel::Block {
                return Some(m);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// JSON & NDJSON output documents
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Copy)]
struct StatsJson {
    files: u64,
    dirs: u64,
    links: u64,
    entries: u64,
    bytes: u64,
}

impl From<size::TreeStats> for StatsJson {
    fn from(s: size::TreeStats) -> Self {
        Self {
            files: s.files,
            dirs: s.dirs,
            links: s.links,
            entries: s.entries,
            bytes: s.bytes,
        }
    }
}

#[derive(Serialize)]
struct PreviewRefusedItem {
    path: String,
    reason: String,
}

#[derive(Serialize)]
struct PreviewErrorItem {
    path: String,
    message: String,
}

#[derive(Serialize)]
struct PreviewResultItem {
    path: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stats: Option<StatsJson>,
    protected: bool,
}

#[derive(Serialize)]
struct PreviewDocument {
    version: u8,
    kind: &'static str,
    mode: &'static str,
    exit_code: i32,
    plan_digest: String,
    would_refuse: bool,
    refused_paths: Vec<PreviewRefusedItem>,
    preview_errors: Vec<PreviewErrorItem>,
    stats: StatsJson,
    total: StatsJson,
    #[serde(skip_serializing_if = "Option::is_none")]
    results: Option<Vec<PreviewResultItem>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    kept_secrets: Vec<String>,
}

#[derive(Serialize)]
struct StructuredError {
    path: String,
    error: String,
    error_code: &'static str,
    retryable: bool,
    hint: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locked_by: Vec<lock_inspector::LockingProcess>,
}

#[derive(Serialize)]
struct RunTotals {
    total: usize,
    succeeded: usize,
    failed: usize,
    skipped: usize,
    cancelled: usize,
}

#[derive(Serialize)]
struct RunResultItem {
    path: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retryable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locked_by: Vec<lock_inspector::LockingProcess>,
}

#[derive(Serialize)]
struct RunDocument {
    version: u8,
    kind: &'static str,
    mode: &'static str,
    exit_code: i32,
    plan_digest: String,
    totals: RunTotals,
    error_counts_by_code: BTreeMap<&'static str, usize>,
    truncated_errors: usize,
    errors: Vec<StructuredError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    results: Option<Vec<RunResultItem>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    kept_secrets: Vec<String>,
}

fn classify_error_detail(
    path: &Path,
    err: &io::Error,
    lock_inspections: &mut usize,
) -> (
    &'static str,
    bool,
    &'static str,
    Vec<lock_inspector::LockingProcess>,
) {
    let msg = err.to_string();
    if err.kind() == io::ErrorKind::Interrupted || zap::messages::is_cancelled(&msg) {
        return (
            "CANCELLED",
            false,
            "Operation was cancelled before this path completed.",
            Vec::new(),
        );
    }
    let reason = failure_report::Reason::classify(&msg);
    let code = failure_report::Reason::stable_code_for_message(&msg);
    let retryable = reason.is_retryable();
    let hint = reason.english_hint();
    let locked_by =
        if reason == failure_report::Reason::Locked && *lock_inspections < MAX_LOCK_INSPECTIONS {
            *lock_inspections += 1;
            lock_inspector::find_locking_processes(path)
        } else {
            Vec::new()
        };
    (code, retryable, hint, locked_by)
}

fn emit_ndjson_line<T: Serialize>(value: &T) {
    let line = serde_json::to_string(value).expect("serializable NDJSON event");
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

fn run_preview_machine(
    options: &cli::CliOptions,
    custom_rules: &[protect::CustomProtectedRule],
    kept_secrets: &[PathBuf],
) -> bool {
    let plan_digest = compute_options_plan_digest(options);
    let preview_mode = preview_mode_for(options);
    let streaming = console::output().json_stream;

    if streaming {
        #[derive(Serialize)]
        struct StartEvent<'a> {
            kind: &'static str,
            mode: &'static str,
            plan_digest: &'a str,
            total_paths: usize,
        }
        emit_ndjson_line(&StartEvent {
            kind: "start",
            mode: "preview",
            plan_digest: &plan_digest,
            total_paths: options.paths.len(),
        });
    }

    let mut total_stats = size::TreeStats::default();
    let mut refused_paths = Vec::new();
    let mut preview_errors = Vec::new();
    let mut would_refuse = false;
    let mut cancelled = false;
    let mut items = Vec::with_capacity(options.paths.len());

    for (idx, path) in options.paths.iter().enumerate() {
        if stop::is_stop_requested() {
            cancelled = true;
            items.push(PreviewResultItem {
                path: path.to_string_lossy().into_owned(),
                status: "cancelled",
                error: Some("cancelled by user".to_owned()),
                stats: None,
                protected: protect::is_dangerous_target(path),
            });
            continue;
        }

        if let Some(matched) = check_custom_block(path, custom_rules) {
            let reason = format!(
                "refusing to delete custom-protected path '{}' (matched rule '{}')",
                path.display(),
                matched.pattern
            );
            would_refuse = true;
            refused_paths.push(PreviewRefusedItem {
                path: path.to_string_lossy().into_owned(),
                reason: reason.clone(),
            });
            items.push(PreviewResultItem {
                path: path.to_string_lossy().into_owned(),
                status: "refused",
                error: Some(reason),
                stats: None,
                protected: true,
            });
            continue;
        }

        match delete::preview_path_detailed(path, &options.filter, preview_mode, false) {
            Ok(report) => {
                total_stats += report.stats;
                if report.would_refuse {
                    would_refuse = true;
                }
                let item_refused = report.would_refuse;
                let item_err = report
                    .refused_paths
                    .first()
                    .map(|r| r.reason.clone())
                    .or_else(|| report.preview_errors.first().map(|e| e.message.clone()));
                for r in report.refused_paths {
                    refused_paths.push(PreviewRefusedItem {
                        path: r.path.to_string_lossy().into_owned(),
                        reason: r.reason,
                    });
                }
                for e in report.preview_errors {
                    if !is_json_mode() {
                        report_error(&e.path, &io::Error::other(e.message.clone()));
                    }
                    preview_errors.push(PreviewErrorItem {
                        path: e.path.to_string_lossy().into_owned(),
                        message: e.message,
                    });
                }
                let status = if item_refused {
                    "refused"
                } else if item_err.is_some() {
                    "failed"
                } else {
                    "preview"
                };
                if streaming {
                    #[derive(Serialize)]
                    struct ProgressEvent<'a> {
                        kind: &'static str,
                        done: usize,
                        total: usize,
                        path: String,
                        status: &'static str,
                        stats: StatsJson,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        error: Option<&'a str>,
                    }
                    emit_ndjson_line(&ProgressEvent {
                        kind: "progress",
                        done: idx + 1,
                        total: options.paths.len(),
                        path: path.to_string_lossy().into_owned(),
                        status,
                        stats: report.stats.into(),
                        error: item_err.as_deref(),
                    });
                }
                items.push(PreviewResultItem {
                    path: path.to_string_lossy().into_owned(),
                    status,
                    error: item_err,
                    stats: Some(report.stats.into()),
                    protected: item_refused || protect::is_dangerous_target(path),
                });
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                cancelled = true;
                items.push(PreviewResultItem {
                    path: path.to_string_lossy().into_owned(),
                    status: "cancelled",
                    error: Some(err.to_string()),
                    stats: None,
                    protected: protect::is_dangerous_target(path),
                });
            }
            Err(err) => {
                let msg = err.to_string();
                if !is_json_mode() {
                    report_error(path, &err);
                }
                preview_errors.push(PreviewErrorItem {
                    path: path.to_string_lossy().into_owned(),
                    message: msg.clone(),
                });
                items.push(PreviewResultItem {
                    path: path.to_string_lossy().into_owned(),
                    status: "failed",
                    error: Some(msg),
                    stats: None,
                    protected: protect::is_dangerous_target(path),
                });
            }
        }
    }

    let exit_code = if cancelled {
        4
    } else if would_refuse {
        3
    } else if !preview_errors.is_empty() {
        1
    } else {
        0
    };

    if !is_json_mode() {
        if exit_code == 4 {
            free_console_if_allocated();
            std::process::exit(4);
        }
        return exit_code == 0;
    }

    let stats_json: StatsJson = total_stats.into();
    let doc = PreviewDocument {
        version: 1,
        kind: if streaming { "summary" } else { "preview" },
        mode: "preview",
        exit_code,
        plan_digest,
        would_refuse,
        refused_paths,
        preview_errors,
        stats: stats_json,
        total: stats_json,
        results: (!options.summary_only).then_some(items),
        kept_secrets: kept_secrets
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    };
    println!(
        "{}",
        serde_json::to_string(&doc).expect("serializable preview document")
    );
    if exit_code != 0 {
        free_console_if_allocated();
        std::process::exit(exit_code);
    }
    true
}

fn emit_run_json(
    options: &cli::CliOptions,
    errors: &[(PathBuf, io::Error)],
    skipped: &[usize],
    kept_secrets: &[PathBuf],
    plan_digest: String,
    kind: &'static str,
) -> bool {
    let error_index: HashMap<_, _> = errors.iter().map(|(p, e)| (p.as_os_str(), e)).collect();
    let mut error_counts_by_code: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut all_errors: Vec<StructuredError> = Vec::with_capacity(errors.len());
    let mut lock_inspections = 0usize;
    let mut code = 0i32;
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut skipped_count = 0usize;
    let mut cancelled = 0usize;

    let mut result_items = if options.summary_only {
        None
    } else {
        Some(Vec::with_capacity(options.paths.len()))
    };

    for (i, path) in options.paths.iter().enumerate() {
        if let Some(err) = error_index.get(path.as_os_str()) {
            let msg = err.to_string();
            let (err_code, retryable, hint, locked_by) =
                classify_error_detail(path, err, &mut lock_inspections);
            *error_counts_by_code.entry(err_code).or_insert(0) += 1;
            let status = if err_code == "CANCELLED" {
                if code == 0 {
                    code = 4;
                }
                cancelled += 1;
                "cancelled"
            } else {
                code = 1;
                failed += 1;
                "failed"
            };
            if let Some(ref mut list) = result_items {
                list.push(RunResultItem {
                    path: path.to_string_lossy().into_owned(),
                    status,
                    error: Some(msg.clone()),
                    error_code: Some(err_code),
                    retryable: Some(retryable),
                    hint: Some(hint),
                    locked_by: locked_by.clone(),
                });
            }
            all_errors.push(StructuredError {
                path: path.to_string_lossy().into_owned(),
                error: msg,
                error_code: err_code,
                retryable,
                hint,
                locked_by,
            });
        } else if skipped.binary_search(&i).is_ok() {
            skipped_count += 1;
            if let Some(ref mut list) = result_items {
                list.push(RunResultItem {
                    path: path.to_string_lossy().into_owned(),
                    status: "skipped",
                    error: None,
                    error_code: None,
                    retryable: None,
                    hint: None,
                    locked_by: Vec::new(),
                });
            }
        } else {
            succeeded += 1;
            if let Some(ref mut list) = result_items {
                list.push(RunResultItem {
                    path: path.to_string_lossy().into_owned(),
                    status: "succeeded",
                    error: None,
                    error_code: None,
                    retryable: None,
                    hint: None,
                    locked_by: Vec::new(),
                });
            }
        }
    }

    let truncated_errors = if let Some(limit) = options.max_errors {
        let excess = all_errors.len().saturating_sub(limit);
        all_errors.truncate(limit);
        excess
    } else {
        0
    };

    let run_mode = if options.quarantine {
        "quarantine"
    } else if options.schedule_reboot {
        "schedule_reboot"
    } else {
        "execute"
    };

    let doc = RunDocument {
        version: 1,
        kind,
        mode: run_mode,
        exit_code: code,
        plan_digest,
        totals: RunTotals {
            total: options.paths.len(),
            succeeded,
            failed,
            skipped: skipped_count,
            cancelled,
        },
        error_counts_by_code,
        truncated_errors,
        errors: all_errors,
        results: result_items,
        kept_secrets: kept_secrets
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    };
    println!(
        "{}",
        serde_json::to_string(&doc).expect("serializable execution document")
    );
    if code != 0 {
        free_console_if_allocated();
        std::process::exit(code);
    }
    true
}

// ---------------------------------------------------------------------------
// Text presentation & interactive confirmation
// ---------------------------------------------------------------------------

const BATCH_INITIAL_QUIET_POLLS: usize = 10;
const BATCH_MAX_POLLS: usize = 300;

fn write_error_log(errors: &[(PathBuf, std::io::Error)]) -> Option<PathBuf> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let log_path =
        std::env::temp_dir().join(format!("zap-errors-{}-{nonce}.log", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&log_path)
        .ok()?;
    let mut writer = BufWriter::new(file);
    for (path, err) in errors {
        writeln!(writer, "{}: {}", path.display(), err).ok()?;
    }
    writer.flush().ok()?;
    Some(log_path)
}

fn elapsed_color(elapsed_secs: f32) -> AnsiColors {
    if elapsed_secs < 5.0 {
        AnsiColors::Green
    } else if elapsed_secs < 30.0 {
        AnsiColors::Yellow
    } else {
        AnsiColors::Red
    }
}

fn report_error(path: &Path, err: &std::io::Error) {
    eprintln!(
        "{} {}: {}",
        styled!(" ERROR ", on_color(AnsiColors::BrightRed).black()),
        styled!(path.display(), bright_yellow()),
        err
    );
}

/// "12 files, 3 folders, 1.2 MB" — or just the size for a single file.
fn describe_preview(stats: &size::TreeStats) -> String {
    if stats.entries == 0 {
        return "nothing matches the filters".to_owned();
    }
    let size = size::format_size(stats.bytes);
    if stats.entries == 1 && stats.files == 1 {
        return size;
    }
    let mut parts = vec![
        format!("{} file(s)", stats.files),
        format!("{} folder(s)", stats.dirs),
    ];
    if stats.links > 0 {
        parts.push(format!("{} link(s)", stats.links));
    }
    parts.push(size);
    parts.join(", ")
}

/// Print one preview line: what deleting `path` would remove, computed
/// with the run's own filters (see `delete::preview_path`).
fn print_preview_line(path: &Path, result: &io::Result<size::TreeStats>) {
    let protected = protect::is_dangerous_target(path);
    let tag = if protected { "  [protected]" } else { "" };
    match result {
        Ok(stats) => eprintln!(
            "  {}  {}{}",
            styled!(path.display(), bright_yellow()),
            styled!(describe_preview(stats), dimmed()),
            styled!(tag, yellow())
        ),
        Err(err) => eprintln!(
            "  {}  {}",
            styled!(path.display(), bright_yellow()),
            styled!(format!("error: {err}"), red())
        ),
    }
}

fn confirm_interactive(options: &cli::CliOptions, kept_secrets: &[PathBuf]) -> io::Result<bool> {
    let dry_run = options.dry_run;
    let recycle = options.recycle;
    let show_sizes = !options.no_size_preview;
    let only_empty = options.only_empty;
    let filter = &options.filter;
    let paths = &options.paths;

    // A pure dry-run never reads an answer, so it must work in pipes and CI.
    // Only the destructive confirmation prompt requires a terminal.
    if !dry_run && !std::io::stdin().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "interactive confirmation requires a terminal (use --yes to skip)",
        ));
    }
    eprintln!();
    eprintln!(
        "{} {}",
        styled!(" PREVIEW ", on_color(AnsiColors::Cyan).black()),
        styled!(
            if dry_run {
                "the following will be deleted:"
            } else {
                "delete the following?"
            },
            bright_white()
        )
    );

    // An explicit dry run previews every path and prints a total; the
    // confirmation prompt previews the first 20 so it appears quickly.
    let preview: Vec<&PathBuf> = if dry_run {
        paths.iter().collect()
    } else {
        paths.iter().take(20).collect()
    };
    let mut failed = false;
    if dry_run || show_sizes {
        let results: Vec<io::Result<size::TreeStats>> = preview
            .iter()
            .map(|path| {
                if only_empty {
                    delete::preview_only_empty(path, true)
                } else if recycle {
                    delete::preview_recycle(path, true)
                } else {
                    delete::preview_path(path, filter, true)
                }
            })
            .collect();

        let mut total = size::TreeStats::default();
        let mut hidden = 0usize;
        for (i, (path, result)) in preview.iter().zip(&results).enumerate() {
            if i < 20 || result.is_err() {
                print_preview_line(path, result);
            } else {
                hidden += 1;
            }
            match result {
                Ok(stats) => total += *stats,
                Err(_) => failed = true,
            }
        }
        if !kept_secrets.is_empty() {
            eprintln!(
                "  {} {} secret path(s) preserved (--keep-secrets)",
                styled!("Kept:", cyan()),
                kept_secrets.len()
            );
        }
        if dry_run {
            if hidden > 0 {
                eprintln!("  ... {hidden} more path(s)");
            }
            eprintln!(
                "\n{} {}",
                styled!("Total:", bright_white()),
                describe_preview(&total)
            );
            return if failed {
                Err(io::Error::other("some paths cannot be deleted (see above)"))
            } else {
                Ok(false)
            };
        }
    } else {
        for path in &preview {
            eprintln!(
                "  {}  {}",
                styled!(path.display(), bright_yellow()),
                styled!("size skipped", dimmed())
            );
        }
    }
    if paths.len() > 20 {
        eprintln!("  ... {} more path(s)", paths.len() - 20);
    }

    let prompt = if recycle {
        "\nMove to Recycle Bin? [y/N]: "
    } else if options.quarantine {
        "\nMove to quarantine? [y/N]: "
    } else if options.schedule_reboot {
        "\nSchedule for deletion on reboot? [y/N]: "
    } else {
        "\nDelete permanently? [y/N]: "
    };
    match console::prompt_confirm_cancelable(prompt) {
        console::ConfirmOutcome::Confirmed => Ok(true),
        console::ConfirmOutcome::Declined => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "cancelled"))
        }
        console::ConfirmOutcome::Cancelled => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "cancelled by user",
        )),
    }
}

fn guard_self_deletion(options: &cli::CliOptions) -> io::Result<()> {
    let exe = std::env::current_exe().ok();
    let exe_name = exe.as_ref().and_then(|p| p.file_name());
    let mut exe_canon: Option<PathBuf> = None;

    for path in &options.paths {
        let name_matches = match (exe_name, path.file_name()) {
            (Some(a), Some(b)) => {
                #[cfg(windows)]
                {
                    a.to_string_lossy()
                        .eq_ignore_ascii_case(&b.to_string_lossy())
                }
                #[cfg(not(windows))]
                {
                    a == b
                }
            }
            _ => false,
        };
        if !name_matches {
            continue;
        }
        if exe_canon.is_none() {
            exe_canon = exe.as_ref().and_then(|p| protect::sanitize_path(p).ok());
        }
        if let (Ok(canon), Some(ref exe_path)) = (protect::sanitize_path(path), &exe_canon) {
            if canon == *exe_path {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "refusing to delete the running executable",
                ));
            }
        }
    }
    Ok(())
}

/// Only a path without a final name can be a drive or share root.
fn refuse_roots(paths: &[PathBuf]) -> io::Result<()> {
    for path in paths.iter().filter(|path| path.file_name().is_none()) {
        if protect::sanitize_path(path).is_ok_and(|real| real.parent().is_none()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to delete filesystem root: {}", path.display()),
            ));
        }
    }
    Ok(())
}

fn collect_dangerous_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut dangerous = Vec::new();
    // Cache `(canonical_parent, children_safe)` per parent path so batches of
    // files or folders in the same directory only canonicalize once and skip
    // per-child attribute syscalls completely when the parent is safe.
    let mut parent_cache: HashMap<&Path, Option<(PathBuf, bool)>> = HashMap::new();
    for path in paths {
        let canonical = if let (Some(raw_parent), Some(name)) = (path.parent(), path.file_name()) {
            let parent = if raw_parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                raw_parent
            };
            let cached = parent_cache.entry(parent).or_insert_with(|| {
                protect::sanitize_path(parent).ok().map(|cp| {
                    let safe = protect::children_cannot_be_protected(&cp);
                    (cp, safe)
                })
            });
            match cached {
                Some((_, true)) => continue,
                Some((cp, false)) => {
                    if is_reparse_or_missing(path) {
                        continue;
                    }
                    // Resolves 8.3 aliases such as PROGRA~1.
                    protect::sanitize_path(path).unwrap_or_else(|_| cp.join(name))
                }
                None => continue,
            }
        } else {
            if is_reparse_or_missing(path) {
                continue;
            }
            match protect::sanitize_path(path) {
                Ok(c) => c,
                Err(_) => continue,
            }
        };
        if canonical.parent().is_none() {
            continue;
        }
        if protect::is_protected_path(&canonical) {
            dangerous.push(canonical);
        }
    }
    dangerous.sort();
    dangerous.dedup();
    dangerous
}

fn is_reparse_or_missing(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let Ok(attrs) = zap::winapi::file_attributes(path) else {
            return true;
        };
        attrs & zap::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return true;
        };
        metadata.file_type().is_symlink()
    }
}

fn confirm_dangerous_deletion(options: &cli::CliOptions) -> io::Result<bool> {
    if options.dry_run {
        return Ok(false);
    }
    let dangerous = collect_dangerous_paths(&options.paths);
    if dangerous.is_empty() {
        return Ok(false);
    }
    if options.silent
        || console::output().stdin0
        || console::output().paths_json
        || !std::io::stdin().is_terminal()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dangerous system path deletion requires interactive confirmation",
        ));
    }
    eprintln!();
    eprintln!(
        "{} dangerous system path deletion requires extra confirmation",
        styled!(" WARNING ", on_color(AnsiColors::Yellow).black())
    );
    for path in dangerous.iter().take(20) {
        eprintln!("  {}", styled!(path.display(), bright_yellow()));
    }
    if dangerous.len() > 20 {
        eprintln!("  ... {} more path(s)", dangerous.len() - 20);
    }
    match console::prompt_confirm_cancelable("Continue? [y/N]: ") {
        console::ConfirmOutcome::Confirmed => Ok(true),
        console::ConfirmOutcome::Declined => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dangerous deletion cancelled",
        )),
        console::ConfirmOutcome::Cancelled => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "cancelled by user",
        )),
    }
}

// ---------------------------------------------------------------------------
// Main deletion orchestration
// ---------------------------------------------------------------------------

fn run_delete(
    mut input: cli::CliOptions,
    custom_rules: &[protect::CustomProtectedRule],
    start: Instant,
) -> bool {
    if input.paths_json {
        match read_paths_json_stdin() {
            Ok(loaded) => {
                input.paths.extend(loaded);
                input.paths_json = false;
            }
            Err(err) => {
                return fail_structured(
                    2,
                    "INVALID_ARGUMENT",
                    false,
                    Some("Pass a JSON array of non-empty path strings on stdin."),
                    &err,
                    false,
                );
            }
        }
    }

    if let Some(recipe_name) = input.recipe.take() {
        if let Err((exit_code, error_code, err)) = apply_recipe(&mut input, &recipe_name) {
            return fail_structured(
                exit_code,
                error_code,
                false,
                Some("Check recipes.ini for valid recipe names and filter syntax."),
                &err,
                false,
            );
        }
    }

    if input.paths.len() > 1 {
        let mut seen = std::collections::HashSet::with_capacity(input.paths.len());
        input
            .paths
            .retain(|p| seen.insert(p.as_os_str().to_owned()));
    }

    let mut kept_secrets = Vec::new();
    if input.git_ignored {
        let mut expanded = Vec::new();
        for root in &input.paths {
            match zap::git_ignored::scan_git_ignored(root, input.keep_secrets) {
                Ok(scan) => {
                    expanded.extend(scan.targets);
                    kept_secrets.extend(scan.kept_secrets);
                }
                Err(err) => {
                    let exit_code = if err.kind() == io::ErrorKind::InvalidInput {
                        2
                    } else {
                        1
                    };
                    return fail_structured(
                        exit_code,
                        cli::error_code_for(&err),
                        false,
                        Some("Ensure each target path is a Git repository root containing .git."),
                        &err,
                        false,
                    );
                }
            }
        }
        expanded.sort();
        expanded.dedup();
        kept_secrets.sort();
        kept_secrets.dedup();
        input.paths = expanded;
        input.git_ignored = false;
    }

    if input.paths.len() > 1 {
        if let Err(err) = zap::path_utils::reject_overlapping_roots(&input.paths) {
            return fail_structured(
                3,
                "OVERLAPPING_ROOTS",
                false,
                Some("Remove nested or duplicate root paths before retrying."),
                &err,
                false,
            );
        }
    }

    // The preview below may already run in parallel. Rayon keeps the first
    // global pool, so it has to follow the profile from the start.
    // Skip initializing the global pool if an explicit thread count will build
    // a dedicated pool instead (and no preview needs the global pool).
    if input.threads.is_none() || input.dry_run || input.needs_confirm {
        zap::parallelism::init_global_pool_for(input.impact.unwrap_or_default());
    }

    // Machine-readable or quiet dry-run preview reports refusals inline
    // (`would_refuse`, `refused_paths`) rather than aborting before preview.
    if input.dry_run && (is_json_mode() || console::output().quiet) {
        return run_preview_machine(&input, custom_rules, &kept_secrets);
    }

    if let Err(err) = guard_self_deletion(&input).and_then(|()| refuse_roots(&input.paths)) {
        return fail_structured(
            3,
            "PROTECTED_PATH",
            false,
            Some("Remove filesystem roots or the running executable from targets."),
            &err,
            false,
        );
    }

    for path in &input.paths {
        if let Some(matched) = check_custom_block(path, custom_rules) {
            let err = io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to delete custom-protected path '{}' (matched rule '{}')",
                    path.display(),
                    matched.pattern
                ),
            );
            return fail_structured(
                3,
                "PROTECTED_PATH",
                false,
                Some("Remove the path from targets or update custom_protected in settings.ini."),
                &err,
                true,
            );
        }
    }

    if input.interactive && !input.dry_run {
        if !std::io::stdin().is_terminal() {
            let err = io::Error::new(
                io::ErrorKind::InvalidInput,
                "interactive picker requires a terminal",
            );
            return fail_structured(2, "NONINTERACTIVE_REQUIRED", false, None, &err, false);
        }
        match console::run_interactive_picker(&input.paths) {
            console::InteractiveOutcome::Confirmed(selected) => {
                if selected.is_empty() {
                    if !input.silent {
                        eprintln!("No paths selected; nothing deleted.");
                    }
                    return true;
                }
                input.paths = selected;
                input.interactive = false;
                input.needs_confirm = false;
            }
            console::InteractiveOutcome::Cancelled => {
                let err = io::Error::new(io::ErrorKind::Interrupted, "cancelled by user");
                return fail_structured(4, "CANCELLED", false, None, &err, true);
            }
        }
    }

    if input.dry_run || input.needs_confirm {
        match confirm_interactive(&input, &kept_secrets) {
            Ok(true) => {
                input.dry_run = false;
                input.needs_confirm = false;
                input.batch = false;
            }
            Ok(false) => return true,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                return fail_structured(4, "CANCELLED", false, None, &err, true);
            }
            Err(err) => {
                return fail_structured(
                    3,
                    cli::error_code_for(&err),
                    false,
                    cli::hint_for(&err),
                    &err,
                    false,
                );
            }
        }
    }

    let options = &input;
    let plan_digest = if options.expect_plan.is_some() || is_json_mode() {
        compute_options_plan_digest(options)
    } else {
        String::new()
    };

    if let Some(ref expected) = options.expect_plan {
        if !plan_digest.eq_ignore_ascii_case(expected.trim()) {
            let err = io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("plan digest mismatch: expected '{expected}', computed '{plan_digest}'"),
            );
            return fail_structured(
                3,
                "PLAN_MISMATCH",
                false,
                Some("Re-run with --dry-run --json to inspect the current plan and obtain a fresh plan_digest."),
                &err,
                true,
            );
        }
    }

    let allow_dangerous = match confirm_dangerous_deletion(options) {
        Ok(a) => a,
        Err(err) if err.kind() == io::ErrorKind::Interrupted => {
            return fail_structured(4, "CANCELLED", false, None, &err, true);
        }
        Err(err) => {
            return fail_structured(
                3,
                "PROTECTED_PATH",
                false,
                Some("Protected system paths require interactive confirmation."),
                &err,
                false,
            );
        }
    };

    if options.max_files.is_some() || options.max_bytes.is_some() {
        let preview_report = match delete::preview_paths(
            &options.paths,
            &options.filter,
            preview_mode_for(options),
            allow_dangerous,
        ) {
            Ok(report) => report,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                return fail_structured(4, "CANCELLED", false, None, &err, true);
            }
            Err(err) => {
                return fail_structured(1, cli::error_code_for(&err), false, None, &err, false);
            }
        };
        if let Some(max_files) = options.max_files {
            if preview_report.stats.files > max_files {
                let err = io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "refusing deletion: preview found {} file(s), exceeding --max-files limit of {max_files}",
                        preview_report.stats.files
                    ),
                );
                return fail_structured(
                    3,
                    "LIMIT_EXCEEDED",
                    false,
                    Some("Narrow the target selection or increase --max-files after reviewing --dry-run."),
                    &err,
                    true,
                );
            }
        }
        if let Some(max_bytes) = options.max_bytes {
            if preview_report.stats.bytes > max_bytes {
                let err = io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "refusing deletion: preview found {} ({} bytes), exceeding --max-bytes limit of {} ({max_bytes} bytes)",
                        size::format_size(preview_report.stats.bytes),
                        preview_report.stats.bytes,
                        size::format_size(max_bytes)
                    ),
                );
                return fail_structured(
                    3,
                    "LIMIT_EXCEEDED",
                    false,
                    Some("Narrow the target selection or increase --max-bytes after reviewing --dry-run."),
                    &err,
                    true,
                );
            }
        }
    }

    if console::output().json_stream {
        #[derive(Serialize)]
        struct StartEvent<'a> {
            kind: &'static str,
            mode: &'static str,
            plan_digest: &'a str,
            total_paths: usize,
        }
        emit_ndjson_line(&StartEvent {
            kind: "start",
            mode: mode_name(options),
            plan_digest: &plan_digest,
            total_paths: options.paths.len(),
        });
    }

    let impact = options.impact.unwrap_or_default();
    zap::process_priority::apply(impact);
    let mut skipped = Vec::new();
    let errors = if options.schedule_reboot {
        run_schedule_reboot(options)
    } else if options.quarantine {
        run_quarantine(options)
    } else if let Some(count) = options.threads {
        let pool = match zap::parallelism::deletion_pool(Some(count), impact) {
            Ok(pool) => pool,
            Err(err) => {
                let io_err = io::Error::other(err);
                return fail_structured(1, "IO_ERROR", false, None, &io_err, false);
            }
        };
        pool.install(|| run_delete_parallel(options, allow_dangerous, true, &mut skipped))
    } else {
        run_delete_parallel(options, allow_dangerous, false, &mut skipped)
    };

    record_journal(options, &errors, &skipped);
    if console::output().json_stream {
        return emit_run_json(
            options,
            &errors,
            &skipped,
            &kept_secrets,
            plan_digest,
            "summary",
        );
    }
    if console::output().json {
        return emit_run_json(
            options,
            &errors,
            &skipped,
            &kept_secrets,
            plan_digest,
            "run",
        );
    }
    if console::output().quiet {
        for (path, err) in &errors {
            report_error(path, err);
        }
        return errors.is_empty();
    }
    let cancelled = errors
        .iter()
        .filter(|(_, e)| {
            e.kind() == io::ErrorKind::Interrupted || zap::messages::is_cancelled(&e.to_string())
        })
        .count();
    if !options.silent && (!skipped.is_empty() || cancelled > 0) {
        println!(
            "{} succeeded, {} failed, {} skipped, {cancelled} cancelled",
            options
                .paths
                .len()
                .saturating_sub(errors.len() + skipped.len()),
            errors.len() - cancelled,
            skipped.len()
        );
    }

    let elapsed = start.elapsed().as_secs_f32();

    if errors.is_empty() {
        if !options.silent {
            println!(
                "Done in {}",
                if console::color(true) {
                    format!("{elapsed:.2}s")
                        .color(elapsed_color(elapsed))
                        .to_string()
                } else {
                    format!("{elapsed:.2}s")
                }
            );
        }
        true
    } else {
        let non_cancelled: Vec<_> = errors
            .into_iter()
            .filter(|(_, e)| {
                e.kind() != io::ErrorKind::Interrupted
                    && !zap::messages::is_cancelled(&e.to_string())
            })
            .collect();
        if non_cancelled.is_empty() {
            free_console_if_allocated();
            std::process::exit(4);
        }
        let error_log = write_error_log(&non_cancelled);
        eprintln!(
            "\n{} {} path(s) failed out of {}",
            styled!(" SUMMARY ", on_color(AnsiColors::BrightRed).black()),
            non_cancelled.len(),
            options.paths.len()
        );
        if let Some(log_path) = error_log {
            eprintln!(
                "{}",
                styled!(
                    format!("  Errors written to {}", log_path.display()),
                    dimmed()
                )
            );
        }
        false
    }
}

fn emit_stream_progress(
    done: usize,
    total: usize,
    path: &Path,
    status: &'static str,
    err: Option<&io::Error>,
) {
    if !console::output().json_stream {
        return;
    }
    #[derive(Serialize)]
    struct ProgressEvent {
        kind: &'static str,
        done: usize,
        total: usize,
        path: String,
        status: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error_code: Option<&'static str>,
    }
    let error = err.map(ToString::to_string);
    let error_code = err.map(|e| {
        let msg = e.to_string();
        if e.kind() == io::ErrorKind::Interrupted || zap::messages::is_cancelled(&msg) {
            "CANCELLED"
        } else {
            failure_report::Reason::stable_code_for_message(&msg)
        }
    });
    emit_ndjson_line(&ProgressEvent {
        kind: "progress",
        done,
        total,
        path: path.to_string_lossy().into_owned(),
        status,
        error,
        error_code,
    });
}

fn run_schedule_reboot(options: &cli::CliOptions) -> Vec<(PathBuf, io::Error)> {
    let outcomes = zap::reboot_delete::schedule_delete_on_reboot(&options.paths);
    let total = options.paths.len();
    let mut errors = Vec::new();
    for (idx, (path, result)) in outcomes.into_iter().enumerate() {
        match result {
            Ok(()) => {
                emit_stream_progress(idx + 1, total, &path, "succeeded", None);
            }
            Err(err) => {
                emit_stream_progress(idx + 1, total, &path, "failed", Some(&err));
                if !options.silent {
                    report_error(&path, &err);
                }
                errors.push((path, err));
            }
        }
    }
    errors
}

fn run_quarantine(options: &cli::CliOptions) -> Vec<(PathBuf, io::Error)> {
    let total = options.paths.len();
    let mut errors = Vec::new();
    for (idx, path) in options.paths.iter().enumerate() {
        if stop::is_stop_requested() {
            let err = io::Error::new(io::ErrorKind::Interrupted, "cancelled by user");
            emit_stream_progress(idx + 1, total, path, "cancelled", Some(&err));
            errors.push((path.clone(), err));
            continue;
        }
        match zap::quarantine::quarantine_path(path) {
            Ok(_entry) => {
                emit_stream_progress(idx + 1, total, path, "succeeded", None);
            }
            Err(err) => {
                emit_stream_progress(idx + 1, total, path, "failed", Some(&err));
                if !options.silent {
                    report_error(path, &err);
                }
                errors.push((path.clone(), err));
            }
        }
    }
    errors
}

/// Record the run outcome in the per-user operation journal. Best-effort:
/// journaling must never fail or slow down a deletion run.
fn record_journal(
    options: &cli::CliOptions,
    errors: &[(PathBuf, std::io::Error)],
    skipped: &[usize],
) {
    if options.dry_run || options.no_journal || journal::is_disabled_by_env() {
        return;
    }
    let action = if options.recycle {
        journal::JournalAction::Recycle
    } else if options.shred {
        journal::JournalAction::Shred
    } else {
        journal::JournalAction::Delete
    };
    let error_index: HashMap<&Path, String> = errors
        .iter()
        .map(|(path, err)| (path.as_path(), err.to_string()))
        .collect();
    let outcomes: Vec<journal::PathOutcome> = options
        .paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            (
                // A relative path is meaningless once the run is over.
                std::path::absolute(path).unwrap_or_else(|_| path.clone()),
                if skipped.binary_search(&i).is_ok() {
                    Some(journal::SKIPPED.into())
                } else {
                    error_index.get(path.as_path()).cloned()
                },
            )
        })
        .collect();
    let _ = if outcomes.len() >= 64 {
        journal::record_compact(action, &outcomes)
    } else {
        journal::record(action, &outcomes)
    };
}

fn run_bulk_file_roots(
    options: &cli::CliOptions,
    files: &[delete::FileRoot],
    allow_dangerous: bool,
) -> Vec<(PathBuf, std::io::Error)> {
    let impact = options.impact.unwrap_or_default();
    let bar = if options.silent || files.len() < 64 {
        None
    } else {
        let bar = indicatif::ProgressBar::new(files.len() as u64);
        bar.set_style(
            ProgressStyle::default_bar()
                .template("Bulk files [{bar:40}] {pos}/{len} {per_sec} ETA {eta} {msg}")
                .unwrap()
                .progress_chars("#>-"),
        );
        bar.set_message("Deleting top-level files");
        Some(bar)
    };

    let summary = delete::delete_partitioned_files_bulk(
        files,
        options.shred,
        allow_dangerous,
        bar.as_ref(),
        impact,
    );
    if let Some(bar) = bar {
        if summary.errors.is_empty() {
            bar.finish_with_message(format!("Deleted {} files", summary.deleted));
        } else {
            bar.finish_with_message(format!(
                "Deleted {}, failed {}",
                summary.deleted,
                summary.errors.len()
            ));
        }
    }

    summary
        .errors
        .into_iter()
        .map(|(path, message)| {
            let err = if zap::messages::is_cancelled(&message) {
                io::Error::new(io::ErrorKind::Interrupted, message)
            } else {
                let err = io::Error::other(message);
                if !options.silent {
                    report_error(&path, &err);
                }
                err
            };
            (path, err)
        })
        .collect()
}

fn delete_single_path(
    path: &Path,
    options: &cli::CliOptions,
    allow_dangerous: bool,
) -> io::Result<delete::DeleteOutcome> {
    let can_vacate = options.instant_vacate
        && !options.recycle
        && !options.contents_only
        && !options.only_empty
        && options.filter.is_empty();

    if can_vacate {
        match zap::instant_vacate::try_vacate_directory(path) {
            zap::instant_vacate::VacateOutcome::Vacated(vacated) => {
                let mut staged_opts = options.to_delete_options(true, allow_dangerous);
                staged_opts.instant_vacate = false;
                let res = delete::delete_path_outcome(&vacated.staged_path, staged_opts);
                if res.is_ok() || std::fs::symlink_metadata(&vacated.staged_path).is_err() {
                    zap::instant_vacate::mark_vacated_cleaned(&vacated.staged_path);
                }
                return res;
            }
            zap::instant_vacate::VacateOutcome::FallbackRequired(_) => {}
        }
    }

    delete::delete_path_outcome(path, options.to_delete_options(true, allow_dangerous))
}

fn run_delete_parallel(
    options: &cli::CliOptions,
    allow_dangerous: bool,
    custom_pool: bool,
    skipped: &mut Vec<usize>,
) -> Vec<(PathBuf, io::Error)> {
    if stop::is_stop_requested() {
        return options
            .paths
            .iter()
            .map(|p| {
                (
                    p.clone(),
                    io::Error::new(io::ErrorKind::Interrupted, "cancelled by user"),
                )
            })
            .collect();
    }
    let impact = options.impact.unwrap_or_default();
    if !options.dry_run
        && !options.recycle
        && !options.only_empty
        && !options.contents_only
        && !options.prune_empty
        && !options.instant_vacate
        && !console::output().json_stream
        && options.filter.is_empty()
        && options.paths.len() >= 2
    {
        // Even two roots may be large directories. Without this, Rayon builds
        // its own pool on first use and ignores the impact profile.
        if !custom_pool {
            zap::parallelism::init_global_pool_for(impact);
        }
        #[cfg(windows)]
        if !options.shred {
            let bar = if options.silent || options.paths.len() < 64 {
                None
            } else {
                let bar = indicatif::ProgressBar::new(options.paths.len() as u64);
                bar.set_style(
                    ProgressStyle::default_bar()
                        .template("Bulk [{bar:40}] {pos}/{len} {per_sec} ETA {eta} {msg}")
                        .unwrap()
                        .progress_chars("#>-"),
                );
                bar.set_message("Deleting");
                Some(bar)
            };
            let errors = delete::delete_roots_bulk(
                &options.paths,
                false,
                allow_dangerous,
                bar.as_ref(),
                impact,
            );
            if let Some(bar) = bar {
                if errors.is_empty() {
                    bar.finish_with_message(format!("Deleted {} items", options.paths.len()));
                } else {
                    bar.finish_with_message(format!("Failed {}", errors.len()));
                }
            }
            if !options.silent {
                for (path, err) in &errors {
                    if err.kind() != io::ErrorKind::Interrupted {
                        report_error(path, err);
                    }
                }
            }
            return errors;
        }
        let partition = delete::partition_roots_no_size(&options.paths);
        let mut errors = if partition.files.is_empty() {
            Vec::new()
        } else {
            run_bulk_file_roots(options, &partition.files, allow_dangerous)
        };
        for (path, msg) in partition.failed {
            let err = io::Error::other(msg);
            if !options.silent {
                report_error(&path, &err);
            }
            errors.push((path, err));
        }
        if partition.dirs.len() >= 2 {
            let dir_errors = delete::delete_partitioned_dirs_bulk(
                &partition.dirs,
                options.shred,
                allow_dangerous,
                impact,
            );
            if !options.silent {
                for (dir, err) in &dir_errors {
                    report_error(dir, err);
                }
            }
            errors.extend(dir_errors);
        } else if let Some(dir) = partition.dirs.first() {
            if stop::is_stop_requested() {
                errors.push((
                    dir.clone(),
                    io::Error::new(io::ErrorKind::Interrupted, "cancelled by user"),
                ));
            } else if let Err(err) =
                delete::delete_path(dir, options.to_delete_options(true, allow_dangerous))
            {
                if !options.silent {
                    report_error(dir, &err);
                }
                errors.push((dir.clone(), err));
            }
        }
        return errors;
    }

    if !custom_pool && !options.recycle {
        zap::parallelism::init_global_pool_for(impact);
    }

    // Recycle mode: one SHFileOperationW call for the whole selection — a
    // single shell roundtrip and a single Explorer "Undo" entry. Validation
    // (roots, protected paths, symlinks) happens per path inside.
    #[cfg(windows)]
    if options.recycle {
        let errors = delete::recycle_paths_validated(&options.paths, allow_dangerous);
        if console::output().json_stream {
            let err_map: HashMap<_, _> = errors.iter().map(|(p, e)| (p.as_os_str(), e)).collect();
            let total = options.paths.len();
            for (i, path) in options.paths.iter().enumerate() {
                if let Some(err) = err_map.get(path.as_os_str()) {
                    emit_stream_progress(i + 1, total, path, "failed", Some(err));
                } else {
                    emit_stream_progress(i + 1, total, path, "succeeded", None);
                }
            }
        }
        if !is_json_mode() && !console::output().quiet {
            for (path, err) in &errors {
                report_error(path, err);
            }
        }
        return errors;
    }

    // One root at a time: directory paths share this pool rather than
    // starting several independent scanners for a mixed selection.
    let total = options.paths.len();
    options
        .paths
        .iter()
        .enumerate()
        .filter_map(|(i, path)| {
            if stop::is_stop_requested() {
                let err = io::Error::new(io::ErrorKind::Interrupted, "cancelled by user");
                emit_stream_progress(i + 1, total, path, "cancelled", Some(&err));
                return Some((path.clone(), err));
            }
            let result = delete_single_path(path, options, allow_dangerous);
            match result {
                Ok(delete::DeleteOutcome::Skipped) => {
                    skipped.push(i);
                    emit_stream_progress(i + 1, total, path, "skipped", None);
                    None
                }
                Ok(delete::DeleteOutcome::Completed) => {
                    emit_stream_progress(i + 1, total, path, "succeeded", None);
                    None
                }
                Err(err) => {
                    let cancelled = err.kind() == io::ErrorKind::Interrupted
                        || zap::messages::is_cancelled(&err.to_string());
                    emit_stream_progress(
                        i + 1,
                        total,
                        path,
                        if cancelled { "cancelled" } else { "failed" },
                        Some(&err),
                    );
                    if !options.silent && !cancelled {
                        report_error(path, &err);
                    }
                    Some((path.clone(), err))
                }
            }
        })
        .collect()
}

#[cfg(windows)]
fn free_console() {
    extern "system" {
        fn FreeConsole() -> i32;
    }
    unsafe {
        FreeConsole();
    }
}

#[cfg(windows)]
fn alloc_console() {
    extern "system" {
        fn AllocConsole() -> i32;
    }
    if unsafe { AllocConsole() } != 0 {
        CONSOLE_ALLOCATED.store(true, Ordering::SeqCst);
    }
}

fn run_batch(
    options: &cli::CliOptions,
    custom_rules: &[protect::CustomProtectedRule],
    start: Instant,
) -> bool {
    let scope = options.batch_scope("zap");
    let paths_dir = batch::batch_paths_dir(&scope);
    let lock_file = batch::batch_lock_file(&scope);

    #[cfg(windows)]
    let manage_console = std::env::var_os("ZAP_HEADLESS").is_none();
    #[cfg(windows)]
    if manage_console {
        free_console();
    }

    let collect = || -> io::Result<Option<Vec<PathBuf>>> {
        let Some(lock) = batch::publish_group(&paths_dir, &lock_file, &options.paths)? else {
            return Ok(None);
        };
        batch::wait_for_batch_quiet(&paths_dir, BATCH_INITIAL_QUIET_POLLS, BATCH_MAX_POLLS);
        batch::finish_group(&paths_dir, &lock_file, Some(lock)).map(Some)
    };
    let group = collect();
    if matches!(group, Ok(None)) {
        return true;
    }
    #[cfg(windows)]
    if manage_console && !CONSOLE_ALLOCATED.load(Ordering::SeqCst) {
        alloc_console();
    }
    let paths = match group {
        Err(e) => {
            return fail_structured(1, cli::error_code_for(&e), false, None, &e, false);
        }
        Ok(Some(paths)) if !paths.is_empty() => paths,
        _ => {
            let err = io::Error::new(io::ErrorKind::InvalidData, "no complete batch selection");
            return fail_structured(1, "INVALID_DATA", false, None, &err, false);
        }
    };
    // One preflight and one execution. Never apply only the initial prefix,
    // then discover an overflow or malformed tail after deletion has begun.
    let mut merged = options.clone();
    merged.paths = paths;
    merged.batch = false;
    run_delete(merged, custom_rules, start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_batch_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("zap-batch-test-{pid}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_paths_skipped_by_stop_are_reported_cancelled() {
        // Regression: paths never started after Ctrl+C produced no error,
        // so the journal recorded them as successfully deleted.
        let _guard = stop::TEST_FLAG_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cli::CliAction::Run(options) = cli::parse_args(
            [
                "--yes",
                "--silent",
                "--no-journal",
                "never-started-a",
                "never-started-b",
            ]
            .map(std::ffi::OsString::from),
        )
        .unwrap() else {
            panic!("expected a run");
        };
        stop::request_stop();
        let errors = run_delete_parallel(&options, false, false, &mut Vec::new());
        stop::reset();
        assert_eq!(errors.len(), 2);
        assert!(errors
            .iter()
            .all(|(_, err)| err.kind() == io::ErrorKind::Interrupted));
    }

    #[cfg(windows)]
    #[test]
    fn short_names_of_protected_folders_need_confirmation() {
        let alias = PathBuf::from(r"C:\PROGRA~1");
        if !alias.exists() {
            return; // 8.3 names are disabled on this volume.
        }
        let dangerous = collect_dangerous_paths(&[alias, std::env::temp_dir().join("x")]);
        assert_eq!(dangerous.len(), 1, "{dangerous:?}");
    }

    #[test]
    fn test_batch_paths_are_read_from_separate_files() {
        let dir = test_batch_dir();
        let first = PathBuf::from(r"C:\Users\ilyam\AppData\Local\Temp\.tmpTsDO5HC");
        let second = PathBuf::from(r"C:\Users\ilyam\AppData\Local\Temp\.tmptNZVas");

        batch::write_batch_paths(&dir, std::slice::from_ref(&first)).unwrap();
        batch::write_batch_paths(&dir, std::slice::from_ref(&second)).unwrap();

        let paths = batch::read_batch_paths(&dir);

        assert_eq!(paths, vec![first, second]);
        assert!(!paths
            .iter()
            .any(|path| { path.to_string_lossy().contains(r".tmpTsDO5HC:\Users\ilyam") }));

        let _ = fs::remove_dir_all(&dir);
    }
}
