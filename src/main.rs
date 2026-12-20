use indicatif::ProgressStyle;
use owo_colors::{AnsiColors, OwoColorize};
use std::collections::HashMap;
#[cfg(any(not(windows), test))]
use std::fs;
use std::fs::OpenOptions;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zap::{batch, cli, delete, journal, protect, size, stop};

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
static CONSOLE_ALLOCATED: AtomicBool = AtomicBool::new(false);

mod console;

macro_rules! styled {
    ($value:expr, $($style:tt)+) => {{
        let value=$value;
        if console::color(false) {value.$($style)+.to_string()} else {value.to_string()}
    }};
}

fn main() {
    let start = Instant::now();

    let mut output = cli::Console::default();
    let action = cli::parse_console(std::env::args_os().skip(1), &mut output);
    console::init(output);
    let action = action.unwrap_or_else(|err| {
        console::fail(&err, 2);
        if !console::output().quiet {
            cli::print_help();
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
        cli::CliAction::ShowJournal(count) => show_journal(count),
        cli::CliAction::Run(mut options) => {
            stop::install_handler();
            let settings = zap::settings::Settings::load();
            options.no_journal |= !settings.journal;
            options.impact = options.impact.or(Some(settings.impact));
            options.threads = options.threads.or(settings.threads);
            if options.batch {
                run_batch(&options, start)
            } else {
                run_delete(options, start)
            }
        }
    };

    #[cfg(windows)]
    if CONSOLE_ALLOCATED.load(Ordering::SeqCst) {
        free_console();
    }

    if !success {
        std::process::exit(1);
    }
}

/// Print the most recent journal entries (newest last) plus the journal
/// location, so users can audit what zap deleted and when.
fn show_journal(count: usize) -> bool {
    let path = journal::journal_path();
    match journal::read_recent(count) {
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
        Err(err) => {
            console::fail(&err, 3);
            false
        }
    }
}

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

fn confirm_interactive(
    paths: &[PathBuf],
    dry_run: bool,
    recycle: bool,
    show_sizes: bool,
    only_empty: bool,
    filter: &zap::filter::FilterConfig,
) -> io::Result<bool> {
    use std::io::IsTerminal;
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
        // A big tree can take seconds. Users can skip the size estimate with
        // --no-size-preview when the prompt must appear immediately. The
        // protected-path confirmation comes later, so preview those too.
        let results: Vec<io::Result<size::TreeStats>> = preview
            .iter()
            .map(|path| {
                if only_empty {
                    delete::preview_only_empty(path, true)
                } else {
                    delete::preview_path(path, filter, true)
                }
            })
            .collect();

        let mut total = size::TreeStats::default();
        let mut hidden = 0usize;
        for (i, (path, result)) in preview.iter().zip(&results).enumerate() {
            // Every failure is shown; successes only for the first 20.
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

    if recycle {
        eprint!("\nMove to Recycle Bin? [y/N]: ");
    } else {
        eprint!("\nDelete permanently? [y/N]: ");
    }
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes") {
        Ok(true)
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "cancelled"))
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
                    cp.join(name)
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
    use std::io::IsTerminal;
    if options.silent || console::output().stdin0 || !std::io::stdin().is_terminal() {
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
    eprint!("Continue? [y/N]: ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes") {
        Ok(true)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dangerous deletion cancelled",
        ))
    }
}

fn run_delete(mut input: cli::CliOptions, start: Instant) -> bool {
    let mut seen = std::collections::HashSet::new();
    input
        .paths
        .retain(|p| seen.insert(p.as_os_str().to_owned()));
    drop(seen);
    if let Err(err) = zap::path_utils::reject_overlapping_roots(&input.paths) {
        console::fail(&err, 3);
        return false;
    }
    let options = &input;
    if let Err(err) = guard_self_deletion(options) {
        console::fail(&err, 3);
        return false;
    }

    // Explicit --dry-run: preview only, never prompts. No --yes/--force:
    // show the preview with sizes, then ask for interactive confirmation.
    if options.dry_run && (console::output().json || console::output().quiet) {
        return console::preview(options);
    }
    if options.dry_run || options.needs_confirm {
        match confirm_interactive(
            &options.paths,
            options.dry_run,
            options.recycle,
            !options.no_size_preview,
            options.only_empty,
            &options.filter,
        ) {
            Ok(true) => {
                let mut real_options = options.clone();
                real_options.dry_run = false;
                real_options.needs_confirm = false;
                real_options.batch = false;
                return run_delete(real_options, start);
            }
            Ok(false) => return true,
            Err(err) => {
                console::fail(&err, 3);
                return false;
            }
        }
    }

    let allow_dangerous = match confirm_dangerous_deletion(options) {
        Ok(a) => a,
        Err(err) => {
            console::fail(&err, 3);
            return false;
        }
    };

    let impact = options.impact.unwrap_or_default();
    zap::process_priority::apply(impact);
    let mut skipped = Vec::new();
    let errors = if let Some(count) = options.threads {
        let pool = match zap::parallelism::deletion_pool(Some(count), impact) {
            Ok(pool) => pool,
            Err(err) => {
                console::fail(&io::Error::other(err), 1);
                return false;
            }
        };
        pool.install(|| run_delete_parallel(options, allow_dangerous, true, &mut skipped))
    } else {
        run_delete_parallel(options, allow_dangerous, false, &mut skipped)
    };

    record_journal(options, &errors, &skipped);
    if console::output().json {
        return console::execution(options, &errors, &skipped);
    }
    if console::output().quiet {
        for (path, err) in &errors {
            report_error(path, err);
        }
        return errors.is_empty();
    }
    let cancelled = errors
        .iter()
        .filter(|(_, e)| zap::messages::is_cancelled(&e.to_string()))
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
        let errors: Vec<_> = errors
            .into_iter()
            .filter(|(_, e)| !zap::messages::is_cancelled(&e.to_string()))
            .collect();
        if errors.is_empty() {
            return false;
        }
        let error_log = write_error_log(&errors);
        eprintln!(
            "\n{} {} path(s) failed out of {}",
            styled!(" SUMMARY ", on_color(AnsiColors::BrightRed).black()),
            errors.len(),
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
                path.clone(),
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
                io::Error::other(message)
            };
            (path, err)
        })
        .collect()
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
        && options.filter.is_empty()
        && options.paths.len() >= 2
    {
        if !custom_pool && options.paths.len() >= 64 {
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
        if !custom_pool && (!partition.dirs.is_empty() || partition.files.len() >= 64) {
            zap::parallelism::init_global_pool_for(impact);
        }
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
        if !console::output().json && !console::output().quiet {
            for (path, err) in &errors {
                report_error(path, err);
            }
        }
        return errors;
    }

    // One root at a time: directory paths share this pool rather than
    // starting several independent scanners for a mixed selection.
    options
        .paths
        .iter()
        .enumerate()
        .filter_map(|(i, path)| {
            if stop::is_stop_requested() {
                return Some((
                    path.clone(),
                    io::Error::new(io::ErrorKind::Interrupted, "cancelled by user"),
                ));
            }
            let result =
                delete::delete_path_outcome(path, options.to_delete_options(true, allow_dangerous));
            if matches!(result, Ok(delete::DeleteOutcome::Skipped)) {
                skipped.push(i);
            }
            result.err().map(|err| {
                if !options.silent && err.kind() != io::ErrorKind::Interrupted {
                    report_error(path, &err);
                }
                (path.clone(), err)
            })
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

fn run_batch(options: &cli::CliOptions, start: Instant) -> bool {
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
            console::fail(&e, 1);
            return false;
        }
        Ok(Some(paths)) if !paths.is_empty() => paths,
        _ => {
            cli::print_error(&io::Error::new(
                io::ErrorKind::InvalidData,
                "no complete batch selection",
            ));
            return false;
        }
    };
    // One preflight and one execution. Never apply only the initial prefix,
    // then discover an overflow or malformed tail after deletion has begun.
    let mut merged = options.clone();
    merged.paths = paths;
    merged.batch = false;
    run_delete(merged, start)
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
